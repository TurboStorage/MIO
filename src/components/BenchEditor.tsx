import { Fragment, useEffect, useRef, useState, type CSSProperties, type DragEvent as ReactDragEvent } from "react";
import { api } from "../api";
import { outstanding } from "../benchOio";
import { clearLatencyTarget, currentFioOs, editTrace, estimateSecs, exportFio, fioDefaultPath, getOfficialDsPreset, importFio, latencyTargetRefusal, loadSaved, officialDsDeviation, parseList, parseNums, parseProfileJson, parseSizeMix, rowName, rowTraceBlock, saveProfiles, seqThreadsWarning, sizeMixText, stepRefusal, trimRefusal, type Profile, type Row } from "../benchProfile";
import { StreamFields } from "./ConsumerBuilder";
import { PtsControls } from "./PtsControls";
import { row, sweep, precondStep, sprandomStep, trimStep, idleStep } from "../benchmarks/kit";
import { BENCH_ROW_MIME as ROW_MIME, BENCH_STEP_MIME as STEP_MIME, clearActiveBenchDrag, getActiveBenchDrag, setActiveBenchDrag } from "../benchStepDnd";
import { fmtBytes } from "../format";
import type { DsProbe } from "../types";
import { NO_PTS_RATES, type PtsRates } from "../ptsEstimate";
import { CloseIcon, DownloadIcon, DuplicateIcon, GearIcon, GripIcon, MoveDownIcon, MoveUpIcon } from "./Icons";
import { SprandomCalculator } from "./SprandomCalculator";
import { InfoTip } from "./InfoTip";
import { BurstFields, DriveMapFields, NumCell, QuietGateFields, SizeCell, SweepSettings, ptsEstimateView } from "./BenchEditorFields";
import "./BenchCategory.css";
import { BENCH_HELP } from "../benchHelp/benchHelp";

/**
 * Everything about a run is editable here: file size, seconds, passes, interval, cache flags, data pattern,
 * and a table of tests (access, block size, read share, queue depth, threads, time, ramp, stop rule).
 * Built-in profiles are only starting points. Sweeps generate many rows at once; fio jobs can be imported.
 */

const fmtTime = (s: number) => (s < 90 ? `${Math.round(s)} s` : s < 5400 ? `${Math.round(s / 60)} min` : `${(s / 3600).toFixed(1)} h`);
const MB = 1024 * 1024;


type StepKind = "workload" | "precond" | "sprandom" | "trim" | "idle";
/** Chip labels and tooltips for the step bar under the table. Task 9 turns the tooltips into InfoTip. */
const STEP_CHIP: Record<StepKind, { label: string; help: string }> = {
  workload: { label: "+ Test Workload", help: "A timed workload test. Click, or drag onto the table." },
  precond: { label: "+ Precondition Workload", help: "A conditioning workload (Pre checked; left out of the curves)." },
  sprandom: { label: "+ SPRandom Pass", help: "Modeled SPRandom preconditioning pass. It writes data and is refused with verify on." },
  trim: { label: "+ TRIM Block", help: "TRIM a share of a test file. Needs the TRIM opt-in on the step." },
  idle: { label: "+ Idle Block", help: "Pause for the Duration before the next step." },
};
const STEP_NAME: Record<StepKind, string> = { workload: "Test", precond: "Precondition", sprandom: "SPRandom", trim: "TRIM", idle: "Idle" };
/** New-step factories for the chips and the drop handler. Field names follow Task 3 (step_kind, spr_*). */
const STEP_FACTORY: Record<StepKind, () => Row> = {
  workload: () => row({ seq: false, bs: 4096, qd: 32, read: 100 }),
  precond: () => precondStep({ name: "Precondition" }),
  sprandom: () => sprandomStep({ name: "SPRandom pass" }),
  trim: () => trimStep({ name: "TRIM block", trim_opt_in: true, trim_pct: 100 }),
  idle: () => idleStep({ name: "Idle" }),
};
/** Phase steps have no workload columns. Workload and precondition rows keep the full row and its knobs. */
const isStepRow = (r: Row) => r.step_kind === "sprandom" || r.step_kind === "trim" || r.step_kind === "idle";
export default function BenchEditor({ profile, onChange, drive, disabled, engineAdvancedEnabled = true, focusSection = null, highlightRowId = null, focusNonce = 0, capacityBytes = null, rates = null }: { profile: Profile; onChange: (p: Profile) => void; drive: string; disabled: boolean; engineAdvancedEnabled?: boolean; focusSection?: string | null; highlightRowId?: string | null; focusNonce?: number; capacityBytes?: number | null; rates?: PtsRates | null }) {
  const [saved, setSaved] = useState<Profile[]>(loadSaved);
  const [name, setName] = useState(profile.name);
  useEffect(() => {
    setName(profile.name);
  }, [profile.name]);
  const [msg, setMsg] = useState("");
  const [armedRow, setArmedRow] = useState<string | null>(null);
  const [dropAt, setDropAt] = useState<number | null>(null);
  const [flashId, setFlashId] = useState<string | null>(null);
  const [calcRow, setCalcRow] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  // Focus from the Execution Blueprint: scroll to the section or row and flash the row for 1.6 s.
  useEffect(() => {
    const root = rootRef.current;
    if (!root) return undefined;
    let target: Element | null = null;
    if (highlightRowId) target = root.querySelector(`tr[data-bench-row-id="${CSS.escape(highlightRowId)}"]`);
    if (!target && focusSection) target = root.querySelector(`[data-bench-section="${CSS.escape(focusSection)}"]`);
    if (target && "scrollIntoView" in target) (target as HTMLElement).scrollIntoView({ block: "center", behavior: "smooth" });
    let timer: number | undefined;
    if (highlightRowId) {
      setFlashId(highlightRowId);
      timer = window.setTimeout(() => setFlashId(null), 1600);
    }
    return () => {
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [focusSection, highlightRowId, focusNonce]);
  const [importing, setImporting] = useState<string | null>(null);
  const [sw, setSw] = useState({ seq: "random", bs: "4K", qd: "1, 4, 16, 64", th: "1", rd: "100, 0" });
  const [showSweep, setShowSweep] = useState(false);
  const [showAdv, setShowAdv] = useState(false);
  const [openRow, setOpenRow] = useState<string | null>(null);
  const [bypassio, setBypassio] = useState<string | null>(null);
  const [dsProbe, setDsProbe] = useState<DsProbe | null>(null);
  const [dsBusy, setDsBusy] = useState(false);
  const [dsMsg, setDsMsg] = useState<string | null>(null);
  const [dsAccept, setDsAccept] = useState(false);
  const downloadDs = () => {
    if (!dsAccept) return;
    setDsBusy(true);
    setDsMsg("Downloading DirectStorage…");
    api.benchInstallTool("directstorage", dsAccept)
      .then(() => {
        setDsMsg("DirectStorage files downloaded and verified. Checking the runtime…");
        return api.dsProbe(drive.trim() && /^[A-Za-z]:/.test(drive.trim()) ? drive.trim().slice(0, 2) : undefined)
          .then((p) => {
            setDsProbe(p);
            if (p.available === true) setDsMsg(`DirectStorage ready (${p.version}).`);
            else setDsMsg(`Files were installed but the runtime did not load: ${p.error ?? "no error reported"}`);
          });
      })
      .catch((err) => setDsMsg(String(err)))
      .finally(() => setDsBusy(false));
  };
  useEffect(() => {
    let alive = true;
    const d = drive.trim();
    if (d && /^[A-Za-z]:/.test(d)) {
      api.bypassioState(d.slice(0, 2)).then((s) => alive && setBypassio(s)).catch(() => alive && setBypassio(null));
      api.dsProbe(d.slice(0, 2)).then((p) => alive && setDsProbe(p)).catch(() => {});
    } else {
      setBypassio(null);
      api.dsProbe().then((p) => alive && setDsProbe(p)).catch(() => {});
    }
    return () => {
      alive = false;
    };
  }, [drive]);
  const hasDsRow = profile.rows.some((r) => r.engine === "dstorage");
  const filterDriverMatch = bypassio?.match(/\b([a-z0-9_.-]+\.sys)\b/i)?.[1];
  const bypassOk = bypassio != null && /currently supported|is supported/i.test(bypassio) && !/partially|not supported|disabled/i.test(bypassio);
  const bypassBlocked = bypassio != null && /partially|not supported|disabled/i.test(bypassio);
  const set = (o: Partial<Profile>) => onChange({ ...profile, ...o });
  const setRow = (id: string, o: Partial<Row>) => set({ rows: profile.rows.map((r) => (r.id === id ? { ...r, ...o } : r)) });
  // A trace name the user types or confirms is the user's own: it clears the imported-profile marker (`trace_pending`).
  const setTrace = (id: string, o: Partial<Row>) => set({ rows: profile.rows.map((r) => (r.id === id ? editTrace(r, o) : r)) });
  const move = (i: number, d: number) => {
    const rows = [...profile.rows];
    const j = i + d;
    if (j < 0 || j >= rows.length) return;
    [rows[i], rows[j]] = [rows[j], rows[i]];
    set({ rows });
  };
  /** Insertion index (0 to rows.length) for a pointer position over the table body. */
  const dropIndexAt = (e: ReactDragEvent<HTMLElement>): number => {
    const el = (e.target as HTMLElement).closest?.("tr[data-bench-row-id], tr[data-drop-index], tr[data-knobs-for]") as HTMLElement | null;
    if (!el) return profile.rows.length;
    if (el.dataset.dropIndex != null) return Number(el.dataset.dropIndex);
    const id = el.dataset.benchRowId ?? el.dataset.knobsFor;
    const idx = profile.rows.findIndex((x) => x.id === id);
    if (idx < 0) return profile.rows.length;
    if (el.dataset.knobsFor != null) return idx + 1;
    const rect = el.getBoundingClientRect();
    return e.clientY < rect.top + rect.height / 2 ? idx : idx + 1;
  };
  const isDragOfInterest = (e: ReactDragEvent<HTMLElement>) => {
    if (getActiveBenchDrag()) return true;
    const types = Array.from(e.dataTransfer.types);
    return types.includes(ROW_MIME) || types.includes(STEP_MIME);
  };
  const onTableDragOver = (e: ReactDragEvent<HTMLElement>) => {
    if (disabled || !isDragOfInterest(e)) return;
    e.preventDefault();
    const active = getActiveBenchDrag();
    const isRow = active ? active.kind === "row" : Array.from(e.dataTransfer.types).includes(ROW_MIME);
    e.dataTransfer.dropEffect = isRow ? "move" : "copy";
    const at = dropIndexAt(e);
    if (at !== dropAt) setDropAt(at);
  };
  const onTableDrop = (e: ReactDragEvent<HTMLElement>) => {
    if (disabled || !isDragOfInterest(e)) return;
    e.preventDefault();
    const at = dropIndexAt(e);
    const active = getActiveBenchDrag();
    clearActiveBenchDrag();
    setDropAt(null);
    setArmedRow(null);
    const rowId = e.dataTransfer.getData(ROW_MIME) || (active?.kind === "row" ? active.id : "");
    const kind = e.dataTransfer.getData(STEP_MIME) || (active?.kind === "step" ? active.step : "");
    if (rowId) {
      const from = profile.rows.findIndex((x) => x.id === rowId);
      if (from < 0) return;
      const rows = [...profile.rows];
      const [moved] = rows.splice(from, 1);
      rows.splice(from < at ? at - 1 : at, 0, moved);
      set({ rows });
    } else if (kind === "workload" || kind === "precond" || kind === "sprandom" || kind === "trim" || kind === "idle") {
      const n = STEP_FACTORY[kind]();
      const rows = [...profile.rows];
      rows.splice(at, 0, n);
      set({ rows });
      setFlashId(n.id);
    }
  };
  // Drag starts only from the grip (armed on mousedown), so text inputs in the row keep working.
  const rowDnd = (r: Row) => ({
    "data-bench-row-id": r.id,
    draggable: armedRow === r.id,
    onDragStart: (e: ReactDragEvent<HTMLTableRowElement>) => {
      setActiveBenchDrag({ kind: "row", id: r.id });
      e.dataTransfer.setData(ROW_MIME, r.id);
      e.dataTransfer.setData("text/plain", r.id);
      e.dataTransfer.effectAllowed = "move";
    },
    onDragEnd: () => {
      setArmedRow(null);
      setDropAt(null);
    },
    onMouseUp: () => setArmedRow(null),
  });
  const gripCell = (r: Row) => (
    <td
      className="be-grip"
      title="Drag to reorder. A new step chip dropped between rows is inserted there."
      onMouseDown={() => {
        if (!disabled) setArmedRow(r.id);
      }}
      onMouseUp={() => setArmedRow(null)}
      style={{ cursor: disabled ? "default" : "grab", userSelect: "none", color: "var(--muted)", padding: "0 4px", width: 22 }}
    >
      <GripIcon />
    </td>
  );
  const flashStyle = (id: string): CSSProperties | undefined =>
    flashId === id ? { outline: "2px solid var(--accent, #5b9cff)", outlineOffset: -2 } : undefined;
  const dropLine = (i: number) =>
    dropAt === i ? (
      <tr data-drop-index={i} aria-hidden="true">
        <td colSpan={17} style={{ padding: 0, height: 0, borderTop: "3px solid var(--accent, #5b9cff)" }} />
      </tr>
    ) : null;
  const renderStepRow = (r: Row, i: number) => {
    const kind = r.step_kind as StepKind;
    const refusal = stepRefusal(r, profile);
    return (
      <tr {...rowDnd(r)} className="be-step-row" style={flashStyle(r.id)}>
        {gripCell(r)}
        <td className="dim">{i + 1}</td>
        <td colSpan={14} className="l">
          <div className="be-step-inline">
            <span className="dim" style={{ fontWeight: 600, minWidth: 68 }}>{STEP_NAME[kind]}</span>
            {kind === "sprandom" && <InfoTip {...BENCH_HELP.stepSprandom} />}
            {kind === "trim" && <InfoTip {...BENCH_HELP.stepTrim} />}
            {kind === "idle" && <InfoTip {...BENCH_HELP.stepIdle} />}
            <input className="be-in be-name" value={r.name} placeholder={STEP_NAME[kind]} onChange={(e) => setRow(r.id, { name: e.target.value })} disabled={disabled} />
            {kind === "sprandom" && (
              <>
                <label title="Over-provisioning ratio for the SPRandom pass (0.01 to 0.99; default 0.15)">
                  OP <NumCell v={r.spr_op} onChange={(n) => setRow(r.id, { spr_op: n })} min={0} w={54} ph="0.15" disabled={disabled} /> <InfoTip {...BENCH_HELP.sprOp} />
                </label>
                <label title="Regions the pass is split into (at least 1; no upper limit, a pass that does not fit free memory is refused). Cache MiB may not exceed one region's size.">
                  Regions <NumCell v={r.spr_num_regions} onChange={(n) => setRow(r.id, { spr_num_regions: n != null ? Math.max(1, Math.round(n)) : undefined })} min={1} w={56} ph="100" disabled={disabled} /> <InfoTip {...BENCH_HELP.sprRegions} />
                </label>
                <label title="Cache size in MiB (0 = no deferral). May not exceed one region's size.">
                  Cache MiB <NumCell v={r.spr_cache_mb} onChange={(n) => setRow(r.id, { spr_cache_mb: n })} min={0} w={56} ph="0" disabled={disabled} /> <InfoTip {...BENCH_HELP.sprCache} />
                </label>
                <button className="be-ic" title="Open the SPRandom calculator for this step" onClick={() => setCalcRow((c) => (c === r.id ? null : r.id))} disabled={disabled}>
                  {calcRow === r.id ? "Hide calculator ▴" : "Calculator ▾"}
                </button>
              </>
            )}
            {kind === "trim" && (
              <>
                <label title="Share of the test file to TRIM (1 to 100). Test files only.">
                  TRIM % <NumCell v={r.trim_pct} onChange={(n) => setRow(r.id, { trim_pct: n != null ? Math.min(100, Math.max(1, Math.round(n))) : undefined })} min={1} w={52} ph="100" disabled={disabled} />
                </label>
                <label className="be-chk" title="Required. Without it no TRIM is sent and the step is refused.">
                  <input type="checkbox" checked={!!r.trim_opt_in} onChange={(e) => setRow(r.id, { trim_opt_in: e.target.checked || undefined })} disabled={disabled} /> TRIM opt-in
                </label>
              </>
            )}
            {kind === "idle" && (
              <label title="Pause this many seconds before the next step (1 or more)">
                Duration s <NumCell v={r.delay_s} onChange={(n) => setRow(r.id, { delay_s: n != null ? Math.max(1, Math.round(n)) : undefined })} min={1} w={56} ph="30" disabled={disabled} />
              </label>
            )}
            {refusal && <span style={{ color: "var(--warn)" }}>{refusal}</span>}
          </div>
          {kind === "sprandom" && calcRow === r.id && (
            <div style={{ width: "100%", marginTop: "var(--sp-2)" }}>
              <SprandomCalculator sizeMb={profile.size_mb} value={{ op: r.spr_op ?? 0.15, regions: r.spr_num_regions ?? 100, cacheMb: r.spr_cache_mb ?? 0 }} onChange={(s) => setRow(r.id, { spr_op: s.op, spr_num_regions: s.regions, spr_cache_mb: s.cacheMb })} compact />
            </div>
          )}
        </td>
        <td className="be-act">
          <button className="be-ic" title="Move up" onClick={() => move(i, -1)} disabled={disabled || i === 0}>
            <MoveUpIcon />
          </button>
          <button className="be-ic" title="Move down" onClick={() => move(i, 1)} disabled={disabled || i === profile.rows.length - 1}>
            <MoveDownIcon />
          </button>
          <button className="be-ic" title="Duplicate" onClick={() => set({ rows: [...profile.rows.slice(0, i + 1), { ...r, id: row().id }, ...profile.rows.slice(i + 1)] })} disabled={disabled}>
            <DuplicateIcon />
          </button>
          <button className="be-ic" title="Delete" onClick={() => set({ rows: profile.rows.filter((x) => x.id !== r.id) })} disabled={disabled}>
            <CloseIcon />
          </button>
        </td>
      </tr>
    );
  };
  const flashTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => clearTimeout(flashTimer.current), []);
  const flash = (t: string) => {
    clearTimeout(flashTimer.current);
    setMsg(t);
    flashTimer.current = window.setTimeout(() => setMsg(""), 4000);
  };

  // Card numbers follow the order on screen: Pre-flight card was removed (DirectStorage lives in External Reference Tools).
  const showPreflight = false;
  const showAdvPanel = showAdv && engineAdvancedEnabled;
  let nextNum = profile.pts ? 5 : 4;
  const preNum = showPreflight ? nextNum++ : 0;
  const advNum = showAdvPanel ? nextNum++ : 0;
  const testsNum = nextNum;

  return (
    <div className="be" ref={rootRef}>
      <section className="be-card" aria-label="Profile tools">
        <div className="be-bar">
          {saved.length > 0 && (
            <label>
              Saved profiles
              <select
                value=""
                disabled={disabled}
                onFocus={() => setSaved(loadSaved())}
                onChange={(e) => {
                  const p = loadSaved().find((x) => x.name === e.target.value);
                  if (p) onChange({ ...p, rows: p.rows.map((r) => ({ ...r })) });
                }}
              >
                <option value="" disabled>
                  Open a saved profile…
                </option>
                {saved.map((p) => (
                  <option key={p.name} value={p.name}>
                    {p.name}
                  </option>
                ))}
              </select>
            </label>
          )}
          <label className="grow">
            Profile name
            <input value={name} onChange={(e) => setName(e.target.value)} placeholder={profile.name} disabled={disabled} />
          </label>
          <button
            className="btn"
            disabled={disabled}
            onClick={() => {
              const n = name.trim() || "My profile";
              const p = { ...profile, name: n };
              const list = [...loadSaved().filter((x) => x.name !== n), p];
              setSaved(list);
              saveProfiles(list);
              onChange(p);
              setName(n);
              flash(`Saved “${n}”.`);
            }}
          >
            Save
          </button>
          {saved.some((p) => p.name === profile.name) && (
            <button
              className="btn"
              disabled={disabled}
              onClick={() => {
                const list = loadSaved().filter((x) => x.name !== profile.name);
                setSaved(list);
                saveProfiles(list);
                flash("Deleted.");
              }}
            >
              Delete saved
            </button>
          )}
          <button className="btn" onClick={() => setImporting("")} disabled={disabled}>
            Import…
          </button>
          <button className="btn" onClick={() => navigator.clipboard.writeText(JSON.stringify(profile, null, 2)).then(() => flash("Profile JSON copied.")).catch(() => flash("Clipboard unavailable."))}>
            Copy JSON
          </button>
          <button className="btn" title="The same tests as a fio job file, to cross-check with fio" onClick={() => {
            let job: string;
            try {
              job = exportFio(profile, fioDefaultPath(drive, currentFioOs()));
            } catch (e) {
              flash(e instanceof Error ? e.message : "Could not export the fio job.");
              return;
            }
            navigator.clipboard.writeText(job).then(() => flash("fio job copied.")).catch(() => flash("Clipboard unavailable."));
          }}>
            Copy as fio
          </button>
          {msg && <span className="dim">{msg}</span>}
        </div>
        {(profile.summary || profile.sources?.length || profile.caveats?.length) && (
          <section className="be-profile-info" aria-label="Profile source and limitations" style={{ display: "grid", gap: "var(--sp-1)", padding: "var(--sp-2) var(--sp-3)", border: "1px solid var(--line)", borderRadius: "var(--r-md)", marginTop: "var(--sp-2)" }}>
            {profile.summary && <div>{profile.summary}</div>}
            {!!profile.caveats?.length && <div><b>Limits:</b> {profile.caveats.join(" ")}</div>}
            {!!profile.sources?.length && <div><b>Sources:</b> {profile.sources.map((source, index) => {
              const match = /https:\/\/[^\s]+/i.exec(source);
              const url = match?.[0].replace(/[.,;\])]+$/, "");
              return <span key={`${source}-${index}`}>{index > 0 ? " · " : " "}{url && match ? <>{source.slice(0, match.index)}<a href={url} target="_blank" rel="noreferrer">{url}</a>{source.slice(match.index + url.length)}</> : source}</span>;
            })}</div>}
          </section>
        )}
        {importing != null && (
          <div className="be-import" style={{ marginTop: "var(--sp-2)" }}>
            <div className="dk-sub">Paste a fio job file or MapIO profile JSON</div>
            <textarea value={importing} onChange={(e) => setImporting(e.target.value)} rows={8} spellCheck={false} placeholder={"[global]\nioengine=windowsaio\nbs=4k\n[randread]\nrw=randread\niodepth=32\nnumjobs=4\nruntime=30"} />
            <div className="be-btns">
              <button
                className="btn"
                onClick={() => {
                  const p = parseProfileJson(importing) ?? importFio(importing);
                  if (!p) return flash("Could not read that as a fio job or profile JSON.");
                  onChange(p);
                  setImporting(null);
                  const pending = p.rows.filter((r) => r.trace_pending).length;
                  flash(`Imported ${p.rows.length} test(s).${pending ? ` ${pending} name a trace file: open their knobs (⚙) and confirm the names before running.` : ""}`);
                }}
              >
                Import
              </button>
              <button className="btn" onClick={() => setImporting(null)}>
                Cancel
              </button>
            </div>
          </div>
        )}
      </section>
      <section className="be-card" aria-label="Run settings and safety">
        <div className="be-card-head"><span className="be-card-num">3</span>Run settings and safety <span className="be-card-sub">passes, cache, pattern, quiet gate, verification</span></div>
      <div className="be-global" data-bench-section="prepare">
        <div className="be-size-cell">
        <label>
          <span className="be-lbl">Test file (MiB) <InfoTip title="Test file size" text="The size of the temporary test file. MapIO prepares it before measuring file workloads." /></span>
          <NumCell v={profile.size_mb} onChange={(n) => set({ size_mb: n ?? 8192 })} min={1} w={76} disabled={disabled} />
        </label>
        <div className="be-row be-size-chips" title="Asset-pack span presets (8 GiB default for DirectStorage; breaks Microsoft's 4 GiB cap)">
          {([4, 8, 16, 32] as const).map((gib) => {
            const mb = gib * 1024;
            return (
              <button
                key={gib}
                type="button"
                className={"btn" + (profile.size_mb === mb ? " primary" : "")}
                style={{ padding: "var(--sp-1) var(--sp-2)", fontSize: "var(--fs-xs)" }}
                disabled={disabled}
                onClick={() => set({ size_mb: mb })}
              >
                {gib}G
              </button>
            );
          })}
        </div>
        </div>
        <label>
          <span className="be-lbl">Seconds per test <InfoTip {...BENCH_HELP.secs} /></span>
          <NumCell v={profile.secs} onChange={(n) => set({ secs: Math.max(1, n ?? 5) })} min={1} disabled={disabled} />
        </label>
        <label title="Each test runs this many measured passes">
          <span className="be-lbl">Passes <InfoTip title="Passes" text="Number of measured repetitions for ordinary workload rows. Individual rows may use a different pass plan." /></span>
          <NumCell v={profile.repeat} onChange={(n) => set({ repeat: Math.max(1, n ?? 1) })} min={1} w={44} disabled={disabled} />
        </label>
        <label title="Median is recommended; peak selects the fastest pass.">
          <span className="be-lbl">Headline <InfoTip {...BENCH_HELP.aggregate} /></span>
          <select value={profile.headline_policy ?? "median"} onChange={(e) => set({ headline_policy: e.target.value as "median" | "peak" })} disabled={disabled}>
            <option value="median">Median</option>
            <option value="peak">Peak (fastest pass)</option>
          </select>
        </label>
        <label title="Pause between tests and passes in seconds">
          <span className="be-lbl">Interval (s) <InfoTip title="Interval" text="Pause between tests and, unless set separately, between passes. Per-row pauses can override it." /></span>
          <NumCell v={profile.gap_ms / 1000} onChange={(n) => set({ gap_ms: Math.round((n ?? 0.3) * 1000) })} w={50} disabled={disabled} />
        </label>
        <label title="What the written data looks like. Zeros flatter drives that compress.">
          <span className="be-lbl">Data <InfoTip {...BENCH_HELP.dataPattern} /></span>
          <select value={profile.pattern} onChange={(e) => set({ pattern: e.target.value as Profile["pattern"] })} disabled={disabled}>
            <option value="random">Random</option>
            <option value="zero">All zeros</option>
            <option value="repeat">Repeating byte</option>
            <option value="unique">Unique per 4K</option>
            <option value="cdm_z">Zero-fill (1 buf/worker)</option>
          </select>
        </label>
        <label id="bench-verify-control" data-bench-section="verify" title="Read-back verification. Every write carries a header (offset, worker, sequence, run id) and a CRC32C; reads are checked and the first mismatch fails the run with its offset. Mixed rows, dedupe, repeating zero-fill and TRIM are refused before the run, and so are a raw device, sprandom, and an offset step that is not a multiple of 4096 bytes.">
          <span className="be-lbl">Verify <InfoTip {...BENCH_HELP.verify} /></span>
          <select value={profile.verify ?? "off"} onChange={(e) => set({ verify: e.target.value as Profile["verify"] })} disabled={disabled}>
            <option value="off">Off</option>
            <option value="on_read">On read</option>
            <option value="write_then_verify">Write, then verify</option>
          </select>
        </label>
        {profile.verify && profile.verify !== "off" && <label id="bench-verify-algo-control" title="The payload digest each 4 KiB verify header carries. CRC32C (the default) uses the 48-byte header; xxhash64 and sha256 use an 80-byte header. fio export writes the nearest fio option: verify=crc32c, verify=xxhash (fio's is XXH32, MapIO's XXH64) and verify=sha256.">
          Digest
          <select value={profile.verify_algo ?? "crc32c"} onChange={(e) => set({ verify_algo: e.target.value as Profile["verify_algo"] })} disabled={disabled}>
            <option value="crc32c">CRC32C</option>
            <option value="xxhash64">xxHash64</option>
            <option value="sha256">SHA-256</option>
          </select>
        </label>}
        {profile.verify && profile.verify !== "off" && <label id="bench-verify-ram-control" title="The verify map keeps 9 bytes per 4 KiB block written. It is held in memory when it fits this share of the memory free at the start; otherwise it goes to a file in MapIO's data folder, so a test of any size can be verified. Empty = 50%.">
          Verify map RAM
          <span className="be-ctl"><NumCell
            v={profile.verify_ram_pct}
            onChange={(n) => set({ verify_ram_pct: n === undefined || Number.isNaN(n) ? undefined : Math.min(100, Math.max(0, Math.round(n))) })}
            min={0}
            w={48}
            ph="50"
            disabled={disabled}
          /><span className="be-unit">%</span></span>
        </label>}
        <label id="bench-flush-timeout-control" title="The longest one flush (FlushFileBuffers or the io_uring fsync) may take, in seconds. A flush still running at the limit is cancelled and the run reports it as timed out. Empty = the 600 s default; 0 = no limit.">
          <span className="be-lbl">Flush time limit (s, 0 = none) <InfoTip title="Flush time limit" text="The longest one flush (FlushFileBuffers or the io_uring fsync) may take, in seconds. A flush still running at the limit is cancelled and the run reports it as timed out. Empty = the 600 s default; 0 = no limit." /></span>
          <NumCell
            v={profile.flush_timeout_s}
            onChange={(n) => set({ flush_timeout_s: n === undefined || Number.isNaN(n) || n < 0 ? undefined : Math.round(n) })}
            min={0}
            w={64}
            ph="600"
            disabled={disabled}
          />
        </label>
      </div>
      <div className="be-opts">
        <label className="be-chk" title="Request unbuffered file I/O; device caches may still affect results.">
          <input type="checkbox" checked={profile.unbuffered} onChange={(e) => set({ unbuffered: e.target.checked })} disabled={disabled} /> No file cache <InfoTip title="Unbuffered I/O" text="Requests I/O without the ordinary OS file cache. Device and controller caches may still affect results." />
        </label>
        <label className="be-chk" title="Linux: every write with FUA (O_DSYNC). Windows: the write-through flag, which did not reach the measured NVMe drive as FUA.">
          <input type="checkbox" checked={profile.write_through} onChange={(e) => set({ write_through: e.target.checked })} disabled={disabled} /> Write-through <InfoTip title="Write-through" text="Requests synchronous writes using O_DSYNC on Linux and FILE_FLAG_WRITE_THROUGH on Windows. The effect on device cache and persistence depends on the operating system, driver and device. Off by default." />
        </label>
        {(profile.pts || profile.dev_skip_quiet_gate) && <label className="be-chk" title="SNIA PTS development runs only: start without waiting for the CPU and disk to be quiet. The run record says the gate was skipped.">
          <input type="checkbox" checked={!!profile.dev_skip_quiet_gate} onChange={(e) => set({ dev_skip_quiet_gate: e.target.checked || undefined })} disabled={disabled} /> Skip quiet gate (dev)
        </label>}
        <label className="be-chk" data-bench-section="quiet" title="Allow benchmarking C: or a busy drive. A failed quiet check is recorded on the run and its rows are flagged quiet_gate_failed, with the background MB/s and IOPS.">
          <input type="checkbox" checked={!!profile.allow_busy_drive} onChange={(e) => set({ allow_busy_drive: e.target.checked })} disabled={disabled} /> Allow busy OS drive <InfoTip {...BENCH_HELP.allowBusy} />
        </label>
        {engineAdvancedEnabled && <button className="btn" type="button" onClick={() => setShowAdv((v) => !v)} disabled={disabled}>
          {showAdv ? "Hide advanced" : "Advanced & sprandom…"}
        </button>}
        <span className="dim be-est">
          {profile.pts
            ? ptsEstimateView(profile.pts, capacityBytes, rates ?? NO_PTS_RATES)
            : `${profile.rows.length} tests · about ${fmtTime(estimateSecs(profile))} · span ${fmtBytes(profile.size_mb * MB)} on ${drive || "the drive"}`}
        </span>
      </div>
      <QuietGateFields quiet={profile.quiet_gate} onChange={(q) => set({ quiet_gate: q })} disabled={disabled} />
      <BurstFields on={!!profile.burst_protocol} settings={profile.burst_settings} onChange={(on, s) => set({ burst_protocol: on || undefined, burst_settings: s })} disabled={disabled} />
      {profile.method === "drive-map" && <DriveMapFields repeats={profile.drive_map_repeats} rotate={profile.drive_map_rotate} trimOptIn={profile.drive_map_trim_opt_in} onChange={(r, rot) => set({ drive_map_repeats: r === 1 ? undefined : r, drive_map_rotate: rot })} onTrimOptIn={(on) => set({ drive_map_trim_opt_in: on })} disabled={disabled} />}
      </section>
      {profile.pts ? <div className="be-card be-card-pts" aria-label="SNIA PTS 2.0.2">
        <div className="be-card-head"><span className="be-card-num">4</span>SNIA PTS 2.0.2 <span className="be-card-sub">Device procedures and file rehearsals</span></div>
        <PtsControls profile={profile} change={onChange} disabled={disabled} />
      {profile.pts && (
        <div className="small dim" style={{ marginBottom: 8 }}>
          {profile.summary}
          <p>A raw target starts with an erase. Choose one of the erases the drive offers next to the ERASE confirmation.
          After it, and after every TRIM step, MapIO waits until the drive is quiet.
          The engine generates the steps from the selected procedure. The rows below preview the workload.</p>
          {!profile.pts.strict && <p>Custom mode records departures including file targets, shortened cells and restricted ranges.</p>}
          <div hidden={!!profile.pts.strict} style={profile.pts.strict ? { display: "none" } : undefined} className="be-row be-pts-fields">
            <span className="be-pts-group">
              <label title="Test only the first N GiB of the drive and pre-fill twice that, instead of the whole drive. Much faster and far fewer writes; every LBA the test reads still holds data. The run is then not a PTS result, and the report says so.">
                Small range (not a PTS result): first
                <NumCell
                  v={profile.pts.active_range_gib}
                  onChange={(n) => set({ pts: { ...profile.pts!, active_range_gib: n && n > 0 ? Math.round(n) : undefined } })}
                  min={0}
                  w={64}
                  ph="all"
                  disabled={disabled}
                />
                GiB
              </label>
              <span className="dim">
                {profile.pts.active_range_gib
                  ? `pre-fill ${profile.pts.active_range_gib * 2} GiB over the first ${profile.pts.active_range_gib} GiB`
                  : "empty = the whole drive (the standard)"}
              </span>
            </span>
            <label title="Seconds per cell. The standard says 60; shorter cells make a quick check (and shorten the 20-minute write check to one cell). Anything but 60 is listed as a departure.">
              Step length
              <NumCell
                v={profile.pts.cell_secs}
                onChange={(n) => set({ pts: { ...profile.pts!, cell_secs: n && n > 0 ? Math.round(n) : undefined } })}
                min={0}
                w={56}
                ph="60"
                disabled={disabled}
              />
              s
            </label>
            {profile.pts.test === "wsat" && <label title="WSAT time bound in whole hours. The standard says 6 (clause 10.2 step 2.2); any length can be set, and anything but 6 is listed as a departure.">
              WSAT length
              <NumCell
                v={profile.pts.wsat_max_hours}
                onChange={(n) => set({ pts: { ...profile.pts!, wsat_max_hours: n && n > 0 ? Math.round(n) : undefined } })}
                min={0}
                w={56}
                ph="6"
                disabled={disabled}
              />
              h
            </label>}
            {!["wsat", "host_idle_recovery", "cross_stimulus_recovery"].includes(profile.pts.test) && <label title="WIPC time cap in seconds. The standard sets no time limit: WIPC runs until 2x user capacity is written. Empty = no cap. Any cap you set stops WIPC early and is listed as a departure (a WIPC cut short is not a 2x pre-conditioning).">
              WIPC cap
              <NumCell
                v={profile.pts.wipc_cap_secs}
                onChange={(n) => set({ pts: { ...profile.pts!, wipc_cap_secs: n && n > 0 ? Math.round(n) : undefined } })}
                min={0}
                w={72}
                ph="none"
                disabled={disabled}
              />
              s
            </label>}
            <label title="The purge also changes the drive's LBA format (only on the one controller type this change was tested with: 0 = 512-byte, 1 = 4096-byte sectors). The disk is held offline and the Format is sent; MapIO then checks the new size and brings the disk online only if that check passes (a failed check leaves it offline until Verify and bring online passes). Choosing the format the drive already has is refused before anything is sent. Needed for the 0.5 KiB cells to run. Keep current = no change.">
              LBA format
              <select
                value={profile.pts.lba_format === undefined ? "" : String(profile.pts.lba_format)}
                onChange={(e) => set({ pts: { ...profile.pts!, lba_format: e.target.value === "" ? undefined : Number(e.target.value) } })}
                disabled={disabled}
              >
                <option value="">Keep current</option>
                <option value="0">512-byte sectors</option>
                <option value="1">4096-byte sectors</option>
              </select>
            </label>
          </div>
        </div>
      )}

      </div> : null}
      {showPreflight && (
        <section className="be-card be-card-preflight" aria-label="Pre-flight">
          <div className="be-card-head"><span className="be-card-num">{preNum}</span>Pre-flight <span className="be-card-sub">BypassIO, the DirectStorage runtime and the standard</span></div>
          <dl className="be-kv">
            <dt className="be-kv-k">BypassIO</dt>
            <dd className="be-kv-v">
              {bypassio ? (
                <span className={"dk-tag " + (bypassBlocked ? "warn" : bypassOk ? "ok" : "")} title={bypassio}>
                  {drive || "drive"}: {bypassOk ? "Supported" : bypassBlocked ? (filterDriverMatch ? `Blocked by ${filterDriverMatch}` : "Partial / Off") : bypassio}
                </span>
              ) : (
                <span className="dim">Pick a drive letter to check BypassIO</span>
              )}
              {bypassBlocked && (
                <span className="small be-kv-warn">
                  {filterDriverMatch ? `Blocking filter driver: ${filterDriverMatch} · ` : ""}
                  {bypassio}
                </span>
              )}
            </dd>
            <dt className="be-kv-k">DirectStorage runtime</dt>
            <dd className="be-kv-v">
              {dsProbe ? (
                <span className="dim">
                  DS {dsProbe.version}
                  {dsProbe.adapters[0] ? ` · ${dsProbe.adapters[0].name} · GDeflate: ${dsProbe.adapters[0].gdeflate_path} · Zstd: ${dsProbe.adapters[0].zstd_path}` : ""}
                </span>
              ) : (
                <span className="dim">{hasDsRow ? "Not checked yet" : "No DirectStorage test in this profile"}</span>
              )}
              {dsProbe && !dsProbe.available && (
                <div role="region" aria-label="DirectStorage licence" className="be-kv-licence">
                  <span className="small dim">
                    DirectStorage is Microsoft&apos;s runtime, licensed by Microsoft (not by MapIO), downloaded from nuget.org (Microsoft.Direct3D.DirectStorage 1.4.0, about 4.5 MB, SHA-256 checked). Read the licence:{" "}
                    <a href="https://www.nuget.org/packages/Microsoft.Direct3D.DirectStorage/1.4.0" target="_blank" rel="noreferrer">https://www.nuget.org/packages/Microsoft.Direct3D.DirectStorage/1.4.0</a>
                    {" "}(licence text is also saved next to the files after install). MapIO does not bundle it.
                  </span>
                  <label className="be-chk small">
                    <input type="checkbox" checked={dsAccept} onChange={(e) => setDsAccept(e.target.checked)} disabled={dsBusy || disabled} /> I accept Microsoft&apos;s DirectStorage licence terms
                  </label>
                  <div>
                    <button type="button" className="btn primary" disabled={dsBusy || disabled || !dsAccept} onClick={downloadDs}>
                      <DownloadIcon /> {dsBusy ? "Downloading…" : "Accept licence & Download engine"}
                    </button>
                  </div>
                </div>
              )}
              {dsMsg && (
                <span className="small dim" role="status">
                  {dsMsg}
                </span>
              )}
            </dd>
            {profile.ds_standard_id && (() => {
              const dev = officialDsDeviation(profile);
              const orig = getOfficialDsPreset(profile.ds_standard_id);
              return (
                <>
                  <dt className="be-kv-k">Official standard</dt>
                  <dd className="be-kv-v">
                    <span className={"dk-tag " + (dev ? "warn" : "ok")}>{dev ? "Custom (Unverified)" : `Official · ${profile.ds_standard_id}`}</span>
                    <span className="dim">
                      {dev
                        ? `Downgraded: ${dev}`
                        : "Locked: 3-pass median Level Load & Open-World + 1-pass 60s Thermal · Quiet gate, BypassIO and GPU_OPTIMIZED required"}
                    </span>
                    {dev && orig && (
                      <button type="button" className="btn-sm" disabled={disabled} onClick={() => onChange(JSON.parse(JSON.stringify(orig)))}>
                        Reset to Official
                      </button>
                    )}
                  </dd>
                </>
              );
            })()}
            {profile.allow_busy_drive && (
              <>
                <dt className="be-kv-k">Busy drive</dt>
                <dd className="be-kv-v">
                  <span className="badge warn" title="The run goes on past a failed quiet check unless Refuse when not quiet is on; quiet_gate_failed is flagged on the rows when it trips.">
                    quiet_gate_failed flagged if busy
                  </span>
                </dd>
              </>
            )}
          </dl>
        </section>
      )}

      {showAdvPanel && (
        <section className="be-card be-card-advanced" aria-label="Advanced and SPRandom">
          <div className="be-card-head"><span className="be-card-num">{advNum}</span>Advanced and SPRandom <span className="be-card-sub">engine knobs, start signal, SPRandom preconditioning</span></div>
          <div className="be-adv-groups">
            <div className="be-adv-group be-adv-engine" role="group" aria-label="Engine">
              <div className="be-adv-title">Engine</div>
              <div className="be-adv-fields">
                <label className="be-adv-field" title="Buffer NUMA placement: local = the drive's node (refused where the node is not known); node:N = that node. With pinning, the pinning order is limited to the node.">
                  NUMA <InfoTip title="NUMA placement" text="Choose where I/O buffers are allocated. Drive-local placement is refused when the drive's node cannot be determined." />
                  <select value={profile.numa ?? "none"} onChange={(e) => set({ numa: e.target.value })} disabled={disabled}>
                    <option value="none">None</option>
                    <option value="local">Drive's node</option>
                    <option value="node:0">Node 0</option>
                    <option value="node:1">Node 1</option>
                  </select>
                </label>
                <label className="be-adv-field be-chk" title="Slot buffers on 2 MiB large pages (Windows: needs the Lock pages in memory right; Linux: reserved huge pages). Refused with a reason when unavailable.">
                  <input type="checkbox" checked={!!profile.large_pages} onChange={(e) => set({ large_pages: e.target.checked })} disabled={disabled} /> Large pages <InfoTip title="Large pages" text="Requests large-page buffers. The run is refused if the required privileges or reserved pages are unavailable." />
                </label>
                <label className="be-adv-field be-chk" title="Each buffer starts on a separate 16 MiB cache-line stride. Not applied with large pages.">
                  <input type="checkbox" checked={!!profile.separate_buffers} onChange={(e) => set({ separate_buffers: e.target.checked })} disabled={disabled} /> Separate buffers <InfoTip title="Separate buffers" text="Places buffers on separate strides. This setting is not applied with large pages." />
                </label>
                <label className="be-adv-field be-chk" title="Run one discarded warm-up pass before measured passes">
                  <input type="checkbox" checked={!!profile.warmup} onChange={(e) => set({ warmup: e.target.checked })} disabled={disabled} /> Warm-up <InfoTip {...BENCH_HELP.warmupPass} />
                </label>
                <label className="be-adv-field" title="Pause between passes of the same test in ms (0 = back-to-back; empty = Interval)">
                  Pass gap (ms) <InfoTip {...BENCH_HELP.passPauseMs} />
                  <NumCell v={profile.pass_gap_ms} onChange={(n) => set({ pass_gap_ms: n })} min={0} w={56} ph="auto" disabled={disabled} />
                </label>
                <label className="be-adv-field" title="Fixed RNG seed for reproducible offsets (fio randseed)">
                  Seed <InfoTip title="Random seed" text="Sets the seed used by the random generators. Keep it the same when comparing matching runs." />
                  <NumCell v={profile.seed} onChange={(n) => set({ seed: n })} min={0} w={72} ph="auto" disabled={disabled} />
                </label>
              </div>
              <p className="be-adv-note">The test file is always sized and filled before measurement.</p>
            </div>
            <div className="be-adv-group" role="group" aria-label="Start signal">
              <div className="be-adv-title">Start signal</div>
              <div className="be-adv-fields">
                <label className="be-adv-field" title="Name of the outside start and stop signals. The run waits at its start gate until another program sends the start. Empty = off.">
                  Name <InfoTip title="Start signal" text="An optional named external signal. The run waits for it before starting." />
                  <input type="text" value={profile.start_control?.name ?? ""} size={12} placeholder="off" disabled={disabled}
                    onChange={(e) => set({ start_control: e.target.value.trim() ? { name: e.target.value.trim(), dir: profile.start_control?.dir } : undefined })} />
                </label>
                <label className="be-adv-field" title="Linux only: the folder for the signal files (absolute, yours, not writable by others). Windows ignores it.">
                  Signal folder <InfoTip title="Signal folder" text="On Linux, the owned folder used for signal files. Windows ignores this path." />
                  <input type="text" value={profile.start_control?.dir ?? ""} size={18} placeholder="Linux only" disabled={disabled || !profile.start_control?.name}
                    onChange={(e) => set({ start_control: profile.start_control ? { ...profile.start_control, dir: e.target.value.trim() || undefined } : undefined })} />
                </label>
                <label className="be-adv-field" title="Start wait limit: the longest the run waits at its gate for the start signal, in seconds (1 to 31536000). Past it the run ends without starting and says so. Empty = wait without a limit.">
                  Wait limit s <InfoTip title="Start wait limit" text="Maximum seconds to wait for the external start signal. Empty waits without a time limit." />
                  <NumCell v={profile.start_control?.wait_limit_s} min={1} w={72} ph="no limit" disabled={disabled || !profile.start_control?.name}
                    onChange={(n) => set({ start_control: profile.start_control ? { ...profile.start_control, wait_limit_s: n } : undefined })} />
                </label>
              </div>
            </div>
            <div className="be-adv-group" role="group" aria-label="Sweep">
              <div className="be-adv-title">Sweep</div>
              <div className="be-adv-fields">
                <SweepSettings sweep={profile.sweep} onChange={(s) => set({ sweep: s })} disabled={disabled} />
              </div>
            </div>
            <div className="be-adv-group be-adv-sprandom" role="group" aria-label="SPRandom preconditioning">
              <div className="be-adv-title">SPRandom preconditioning</div>
              <div className="be-adv-fields">
                <label className="be-adv-field be-chk" title="Run the SPRandom preconditioning pass before measurement; steady state is not established by this step alone.">
                  <input type="checkbox" checked={!!profile.sprandom} onChange={(e) => set({ sprandom: e.target.checked })} disabled={disabled} /> Precondition <InfoTip {...BENCH_HELP.sprandom} />
                </label>
                <label className="be-adv-field" title="Over-provisioning ratio for SPRandom (fio spr_op, default 0.15)">
                  OP ratio <InfoTip {...BENCH_HELP.sprOp} />
                  <NumCell v={profile.spr_op} onChange={(n) => set({ spr_op: n })} min={0} w={54} ph="0.15" disabled={disabled || !profile.sprandom} />
                </label>
                <label className="be-adv-field" title="Number of SPRandom regions (fio spr_num_regions, default 100)">
                  Regions <InfoTip {...BENCH_HELP.sprRegions} />
                  <NumCell v={profile.spr_num_regions} onChange={(n) => set({ spr_num_regions: n })} min={1} w={56} ph="100" disabled={disabled || !profile.sprandom} />
                </label>
                <label className="be-adv-field" title="Optional SSD cache size in MB for deferred invalidation (fio spr_cache_size)">
                  Cache MB <InfoTip {...BENCH_HELP.sprCache} />
                  <NumCell v={profile.spr_cache_mb} onChange={(n) => set({ spr_cache_mb: n })} min={0} w={56} ph="0" disabled={disabled || !profile.sprandom} />
                </label>
              </div>
            </div>
          </div>
        </section>
      )}

      <section className="be-card be-card-tests" aria-label="Tests">
        <div className="be-card-head"><span className="be-card-num">{testsNum}</span>Tests &amp; sequence <span className="be-card-sub">drag a chip into the workload map or table to insert; drag ⋮⋮ handles to reorder; click × to remove</span></div>
        <div style={{ display: "flex", flexWrap: "wrap", gap: "var(--sp-3)", alignItems: "center", marginBottom: "var(--sp-2)" }}>
          <div className="be-btns be-step-bar" style={{ margin: 0, flexWrap: "wrap", alignItems: "center" }}>
            <span className="dim small" style={{ fontWeight: 600 }}>Tests:</span>
            <button
              className="btn"
              disabled={disabled}
              draggable={!disabled}
              title={STEP_CHIP.workload.help}
              onDragStart={(e) => {
                setActiveBenchDrag({ kind: "step", step: "workload" });
                e.dataTransfer.setData(STEP_MIME, "workload");
                e.dataTransfer.setData("text/plain", "workload");
                e.dataTransfer.effectAllowed = "copy";
              }}
              onDragEnd={() => clearActiveBenchDrag()}
              onClick={() => {
                const n = STEP_FACTORY.workload();
                set({ rows: [...profile.rows, n] });
                setFlashId(n.id);
              }}
            >
              {STEP_CHIP.workload.label}
            </button>
          </div>
          <div className="be-btns be-step-bar" style={{ margin: 0, flexWrap: "wrap", alignItems: "center" }}>
            <span className="dim small" style={{ fontWeight: 600 }}>Modifiers (drop between):</span>
            {(["trim", "idle", "precond", "sprandom"] as StepKind[]).map((k) => (
              <button
                key={k}
                className="btn"
                disabled={disabled}
                draggable={!disabled}
                title={STEP_CHIP[k].help}
                onDragStart={(e) => {
                  setActiveBenchDrag({ kind: "step", step: k });
                  e.dataTransfer.setData(STEP_MIME, k);
                  e.dataTransfer.setData("text/plain", k);
                  e.dataTransfer.effectAllowed = "copy";
                }}
                onDragEnd={() => clearActiveBenchDrag()}
                onClick={() => {
                  const n = STEP_FACTORY[k]();
                  set({ rows: [...profile.rows, n] });
                  setFlashId(n.id);
                }}
              >
                {STEP_CHIP[k].label}
              </button>
            ))}
          </div>
        </div>
      <div className="be-table-wrap" data-bench-section="steps">
        <table className="be-table">
          <thead>
            <tr>
              <th className="be-grip" aria-label="Drag handle" title="Drag to reorder" style={{ width: 22 }} />
              <th>#</th>
              <th className="l">Name</th>
              <th>Access</th>
              <th>Block <InfoTip {...BENCH_HELP.block} /></th>
              <th>Read % <InfoTip {...BENCH_HELP.readPct} /></th>
              <th>Queue <InfoTip {...BENCH_HELP.queue} /></th>
              <th>Threads <InfoTip {...BENCH_HELP.threads} /></th>
              <th>Outstanding <InfoTip {...BENCH_HELP.outstanding} /></th>
              <th>Secs <InfoTip {...BENCH_HELP.secs} /></th>
              <th>Ramp <InfoTip {...BENCH_HELP.ramp} /></th>
              <th>Idle <InfoTip {...BENCH_HELP.idle} /></th>
              <th>Sync <InfoTip {...BENCH_HELP.sync} /></th>
              <th>Stop when <InfoTip {...BENCH_HELP.stopConditions} /></th>
              <th><span className="sr-only">Stop value</span></th>
              <th>Pre <InfoTip {...BENCH_HELP.pre} /></th>
              <th><span className="sr-only">Actions</span></th>
            </tr>
          </thead>
          <tbody onDragOver={onTableDragOver} onDrop={onTableDrop} onDragLeave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDropAt(null); }}>
            {profile.rows.map((r, i) => (
              <Fragment key={r.id}>
              {dropLine(i)}
              {isStepRow(r) ? renderStepRow(r, i) : (
              <tr {...rowDnd(r)} style={flashStyle(r.id)}>
                {gripCell(r)}
                <td className="dim">{i + 1}</td>
                <td className="l">
                  <input className="be-in be-name" value={r.name || rowName({ ...r, name: "" })} onChange={(e) => setRow(r.id, { name: e.target.value })} disabled={disabled} />
                </td>
                <td>
                  <select value={r.seq ? "seq" : "rnd"} onChange={(e) => setRow(r.id, { seq: e.target.value === "seq" })} disabled={disabled || !!r.streams}>
                    <option value="seq">Sequential</option>
                    <option value="rnd">Random</option>
                  </select>
                </td>
                <td>
                  <SizeCell v={r.bs} onChange={(n) => setRow(r.id, { bs: n })} disabled={disabled || !!r.streams} />
                </td>
                <td>
                  <NumCell v={r.read} onChange={(n) => setRow(r.id, { read: Math.min(100, n ?? 100) })} w={46} disabled={disabled || !!r.streams} />
                </td>
                <td>
                  <NumCell v={r.qd} onChange={(n) => setRow(r.id, { qd: Math.max(1, n ?? 1) })} min={1} w={46} disabled={disabled || !!r.streams} />
                </td>
                <td>
                  <NumCell v={r.threads} onChange={(n) => setRow(r.id, { threads: Math.max(1, n ?? 1) })} min={1} w={42} disabled={disabled || !!r.streams} />
                </td>
                <td className="mono dim" title="queue x threads">
                  = {r.shared_qd ?? (r.streams ? r.streams.reduce((n,s) => n + s.qd*s.threads, 0) : outstanding(r.qd, r.threads))} outstanding
                  {r.streams && <button className="btn small" disabled={disabled} onClick={() => setOpenRow(r.id)}>Edit streams</button>}
                  {(() => {
                    const w = r.streams || r.file_count ? null : seqThreadsWarning(r);
                    if (!w) return null;
                    return (
                      <div style={{ color: "var(--warn)", whiteSpace: "normal", maxWidth: 220 }} title={w.text} role="alert">
                        <span>Sequential: scale queue depth, not threads.</span>
                        {w.fix && (
                          <button className="btn small" style={{ marginLeft: "var(--sp-2)" }} disabled={disabled} onClick={() => setRow(r.id, { qd: w.fix!.qd, threads: w.fix!.threads })}>
                            Use queue {w.fix.qd}, threads 1
                          </button>
                        )}
                      </div>
                    );
                  })()}
                </td>
                <td>
                  <NumCell v={r.secs} onChange={(n) => setRow(r.id, { secs: n })} ph={String(profile.secs)} w={46} disabled={disabled} />
                </td>
                <td>
                  <NumCell v={r.ramp} onChange={(n) => setRow(r.id, { ramp: n })} ph="0" w={40} disabled={disabled} />
                </td>
                <td>
                  <NumCell v={r.delay_s} onChange={(n) => setRow(r.id, { delay_s: n })} ph="–" w={40} disabled={disabled} />
                </td>
                <td>
                  <input type="checkbox" checked={!!r.flush} onChange={(e) => setRow(r.id, { flush: e.target.checked })} disabled={disabled} title="FlushFileBuffers after every write" />
                </td>
                <td>
                  <select value={r.stop} onChange={(e) => setRow(r.id, { stop: e.target.value as Row["stop"], stopVal: e.target.value === "ops" ? 1_000_000 : e.target.value === "bytes" ? profile.size_mb : e.target.value === "steady" ? 10 : undefined, split_bytes: e.target.value === "bytes" ? r.split_bytes : false })} disabled={disabled}>
                    <option value="time">Time is up</option>
                    <option value="ops">N requests done</option>
                    <option value="bytes">N MB moved</option>
                    <option value="steady">Speed settles</option>
                  </select>
                  {r.stop === "steady" && (
                    <select value={r.steady_metric ?? "mbps"} onChange={(e) => setRow(r.id, { steady_metric: e.target.value })} disabled={disabled} title="What the steady-state rule judges (build list 17). Latency needs full accounting, not lean.">
                      <option value="mbps">MB/s</option>
                      <option value="iops">IOPS</option>
                      <option value="lat_mean">mean latency</option>
                      <option value="lat_p99">p99 latency</option>
                    </select>
                  )}
                </td>
                <td>
                  {r.stop !== "time" && (
                    <span className="be-stopval">
                      <NumCell v={r.stopVal} onChange={(n) => setRow(r.id, { stopVal: n })} w={r.stop === "ops" ? 78 : 56} disabled={disabled} />
                      <small>{r.stop === "ops" ? "requests" : r.stop === "bytes" ? "MB" : "s per round"}</small>
                      {r.stop === "bytes" && (
                        <label className="be-chk" title="Split MB across threads and finish when the slowest worker completes (AI checkpoint mode)">
                          <input type="checkbox" checked={!!r.split_bytes} onChange={(e) => setRow(r.id, { split_bytes: e.target.checked })} disabled={disabled} /> split <InfoTip {...BENCH_HELP.splitBytes} />
                        </label>
                      )}
                    </span>
                  )}
                </td>
                <td>
                  <input type="checkbox" checked={!!r.pre} onChange={(e) => setRow(r.id, { pre: e.target.checked })} disabled={disabled} />
                </td>
                <td className="be-act"><div className="be-act-lane">
                  <button className="be-ic" title="Move up" onClick={() => move(i, -1)} disabled={disabled || i === 0}>
                    <MoveUpIcon />
                  </button>
                  <button className="be-ic" title="Move down" onClick={() => move(i, 1)} disabled={disabled || i === profile.rows.length - 1}>
                    <MoveDownIcon />
                  </button>
                  <button className="be-ic" title="Duplicate" onClick={() => set({ rows: [...profile.rows.slice(0, i + 1), { ...r, id: row().id }, ...profile.rows.slice(i + 1)] })} disabled={disabled}>
                    <DuplicateIcon />
                  </button>
                  {latencyTargetRefusal(r) && (
                    <button className="be-ic" style={{ color: "var(--warn)" }} title={`Refused by the engine: ${latencyTargetRefusal(r)}. Open the knobs (⚙) to clear it.`} onClick={() => setOpenRow(r.id)} disabled={disabled}>
                      !
                    </button>
                  )}
                  {rowTraceBlock(r) && (
                    <button className="be-ic" style={{ color: "var(--warn)" }} title={`${rowTraceBlock(r)} Open the knobs (⚙) to fix it.`} onClick={() => setOpenRow(r.id)} disabled={disabled}>
                      !
                    </button>
                  )}
                  {!latencyTargetRefusal(r) && trimRefusal(r, profile) && (
                    <button className="be-ic" style={{ color: "var(--warn)" }} title={`TRIM: ${trimRefusal(r, profile)}. Open the knobs (⚙).`} onClick={() => setOpenRow(r.id)} disabled={disabled}>
                      !
                    </button>
                  )}
                  <button className="be-ic" title="More per-test knobs (range, alignment, distribution, rate cap, compress/dedupe, think, fsync)" onClick={() => setOpenRow(openRow === r.id ? null : r.id)} disabled={disabled}>
                    <GearIcon />
                  </button>
                  <button className="be-ic" title="Delete" onClick={() => set({ rows: profile.rows.filter((x) => x.id !== r.id) })} disabled={disabled}>
                    <CloseIcon />
                  </button>
                  </div>
                </td>
              </tr>
              )}
              {openRow === r.id && !isStepRow(r) && (
                <tr key={`${r.id}-knobs`} data-knobs-for={r.id}>
                  <td colSpan={17} style={{ padding: "var(--sp-2) var(--sp-3)", background: "rgba(255,255,255,0.03)" }}>
                    <StreamFields r={r} change={patch => setRow(r.id,patch)} disabled={disabled}/>
                    <div className="be-knobs" role="group" aria-label="Row options">
                      <label title="I/O engine: Win32 overlapped IOCP or Microsoft DirectStorage 1.4 (same request size, same submitted backlog — not QD-equivalent)">
                        Engine{" "}
                        <select
                          value={r.engine ?? "win32"}
                          onChange={(e) => {
                            const eng = e.target.value as "win32" | "dstorage";
                            setRow(r.id, eng === "dstorage"
                              ? { engine: "dstorage", read: 100, ds_format: r.ds_format ?? "uncompressed", ds_destination: r.ds_destination ?? "gpu", ds_staging_mb: r.ds_staging_mb ?? 128, ds_batch_size: r.ds_batch_size ?? r.qd, ds_sustained: r.ds_sustained ?? true }
                              : { engine: "win32" });
                          }}
                          disabled={disabled}
                        >
                          <option value="win32">Win32 (IOCP)</option>
                          <option value="dstorage">DirectStorage 1.4</option>
                        </select>
                      </label>
                      {r.engine === "dstorage" && (
                        <>
                          <label title="DirectStorage compression / GACL format (Zstd & GACL require CreateQueue1)">
                            DS format{" "}
                            <select value={r.ds_format ?? "uncompressed"} onChange={(e) => setRow(r.id, { ds_format: e.target.value as Row["ds_format"] })} disabled={disabled}>
                              <option value="uncompressed">Uncompressed</option>
                              <option value="gpugdeflate">GPU GDeflate</option>
                              <option value="cpugdeflate">CPU GDeflate</option>
                              <option value="gpuzstd">GPU Zstd</option>
                              <option value="cpuzstd">CPU Zstd</option>
                              <option value="gpugacl">GPU GACL (BCn)</option>
                              <option value="cpugacl">CPU GACL (BCn)</option>
                            </select>
                          </label>
                          <label title="DirectStorage destination: GPU D3D12 buffer or system memory">
                            Dest{" "}
                            <select value={r.ds_destination ?? "gpu"} onChange={(e) => setRow(r.id, { ds_destination: e.target.value as "memory" | "gpu" })} disabled={disabled}>
                              <option value="gpu">GPU buffer</option>
                              <option value="memory">System memory</option>
                            </select>
                          </label>
                          <label title="DirectStorage staging buffer size in MiB">
                            Staging MiB <NumCell v={r.ds_staging_mb ?? 128} onChange={(n) => setRow(r.id, { ds_staging_mb: n ?? 128 })} min={1} w={54} disabled={disabled} />
                          </label>
                          <label title="Requests submitted per EnqueueRequests batch (same backlog, not QD-equivalent)">
                            Batch <NumCell v={r.ds_batch_size ?? r.qd} onChange={(n) => setRow(r.id, { ds_batch_size: n ?? r.qd })} min={1} w={50} disabled={disabled} />
                          </label>
                          <label title="DirectStorage built-in CPU decompression worker threads (blank = runtime default)">
                            CPU decomp threads <NumCell v={r.ds_cpu_threads} onChange={(n) => setRow(r.id, { ds_cpu_threads: n })} min={1} w={46} ph="auto" disabled={disabled} />
                          </label>
                          <label title="DirectStorage NumSubmitThreads (blank = runtime default)">
                            Submit threads <NumCell v={r.ds_submit_threads} onChange={(n) => setRow(r.id, { ds_submit_threads: n })} min={1} w={46} ph="auto" disabled={disabled} />
                          </label>
                          <label title="DirectStorage workload mode">
                            Workload{" "}
                            <select value={r.ds_workload_mode ?? "sustained"} onChange={(e) => setRow(r.id, { ds_workload_mode: e.target.value as Row["ds_workload_mode"] })} disabled={disabled}>
                              <option value="sustained">Sustained</option>
                              <option value="level_load">Level Load (Time-to-Load)</option>
                              <option value="open_world_random">Open-World Random (64K–4M)</option>
                              <option value="sustained_thermal">Sustained Thermal</option>
                            </select>
                          </label>
                          <label title="Chunk access order across the 8-32 GiB span">
                            Pattern{" "}
                            <select value={r.ds_access_pattern ?? (r.seq ? "sequential" : "random")} onChange={(e) => setRow(r.id, { ds_access_pattern: e.target.value as Row["ds_access_pattern"], seq: e.target.value === "sequential" })} disabled={disabled}>
                              <option value="sequential">Sequential</option>
                              <option value="random">Random</option>
                              <option value="mixed_game">Mixed Game (64K–4M)</option>
                            </select>
                          </label>
                          <label title="Deterministic procedural asset compressibility preset">
                            Asset preset{" "}
                            <select value={r.ds_compress_preset ?? "raw_assets"} onChange={(e) => setRow(r.id, { ds_compress_preset: e.target.value as Row["ds_compress_preset"] })} disabled={disabled}>
                              <option value="raw_assets">raw_assets (~0.50x)</option>
                              <option value="game_mix">game_mix (~0.75x)</option>
                              <option value="high_entropy">high_entropy (~0.98x)</option>
                            </select>
                          </label>
                          <label title="Fixed GPU VRAM ring buffer in MiB (256-512 MiB)">
                            VRAM ring MiB <NumCell v={r.ds_vram_ring_mb} onChange={(n) => setRow(r.id, { ds_vram_ring_mb: n })} min={1} w={50} ph="256" disabled={disabled} />
                          </label>
                          <label className="be-chk" title="Keep queue continuously fed with double-buffered batches">
                            <input type="checkbox" checked={r.ds_sustained ?? true} onChange={(e) => setRow(r.id, { ds_sustained: e.target.checked })} disabled={disabled} /> Sustained
                          </label>
                          <label title="Optional existing archive path (e.g. Microsoft GpuDecompressionBenchmark archive with .metadata beside it)">
                            Archive <input className="be-in" style={{ width: 160 }} placeholder="auto" value={r.ds_archive_path ?? ""} onChange={(e) => setRow(r.id, { ds_archive_path: e.target.value || undefined })} disabled={disabled} />
                          </label>
                        </>
                      )}
                      <label title="Active range start offset in MB (fio offset)">
                        Offset MiB <NumCell v={r.offset_mb} onChange={(n) => setRow(r.id, { offset_mb: n })} w={56} ph="0" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.offsetRange} />
                      </label>
                      <label title="Active range length in MB (fio size)">
                        Range MiB <NumCell v={r.range_mb} onChange={(n) => setRow(r.id, { range_mb: n })} w={56} ph="full" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.sizeRange} />
                      </label>
                      <label title="Offset alignment in bytes (fio blockalign, default = block size)">
                        Align B <NumCell v={r.align} onChange={(n) => setRow(r.id, { align: n })} min={512} w={60} ph="bs" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.align} />
                      </label>
                      <label title="Random distribution (fio random_distribution: uniform, zipf:1.1, pareto:0.9, normal:0.15)">
                        Dist <input className="be-in" style={{ width: 88 }} placeholder="uniform" value={r.dist ?? ""} onChange={(e) => setRow(r.id, { dist: e.target.value || undefined })} disabled={disabled} />
                      <InfoTip {...BENCH_HELP.distribution} />
                      </label>
                      <label className="be-chk" title="No-repeat random permutation over slots: every slot once before any repeats. This is fio's default offset tracking; fio's norandommap=1 is MapIO's default (offsets can repeat).">
                        <input type="checkbox" checked={!!(r.no_repeat ?? r.norandommap)} onChange={(e) => setRow(r.id, { no_repeat: e.target.checked, norandommap: undefined })} disabled={disabled} /> No-repeat
                      <InfoTip {...BENCH_HELP.noRepeatPermutation} />
                      </label>
                      <label className="be-chk" title="fio disable_slat=1: skip the clock read taken when the OS accepts each request, one clock read fewer per request. Total latency is unchanged; the row reports no slat/clat split.">
                        <input type="checkbox" checked={r.disable_slat === true} onChange={(e) => setRow(r.id, { disable_slat: e.target.checked || undefined })} disabled={disabled} /> No slat
                      </label>
                      <label title="IOPS cap across all threads (fio rate_iops)">
                        Rate IOPS <NumCell v={r.rate_iops} onChange={(n) => setRow(r.id, { rate_iops: n })} w={64} ph="–" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.rateIops} />
                      </label>
                      <label title="Throughput cap in MB/s across all threads (fio rate)">
                        Rate MB/s <NumCell v={r.rate_mbps} onChange={(n) => setRow(r.id, { rate_mbps: n })} w={58} ph="–" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.rateMbps} />
                      </label>
                      <label title="TRIM in the mix: this % of turns trim one block of the test file instead of sending a request. Test files only; blocking QD1 row with writes, unpaced. On a row that also reads, reads of trimmed blocks are counted and noted in the result. Needs the TRIM opt-in.">
                        Trim mix % <NumCell v={r.trim_mix_pct} onChange={(n) => setRow(r.id, { trim_mix_pct: n != null ? Math.min(100, n) : undefined })} w={48} ph="0" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.trimMix} />
                      </label>
                      <label className="be-chk" title="TRIM opt-in for this row: its TRIM in the mix and TRIM percent are sent. A TRIM is a command to the drive under the test file; never on the system drive. Off by default; does not turn on preallocation.">
                        <input type="checkbox" checked={!!r.trim_opt_in} onChange={(e) => setRow(r.id, { trim_opt_in: e.target.checked || undefined })} disabled={disabled} /> TRIM opt-in
                      <InfoTip {...BENCH_HELP.trimOptIn} />
                      </label>
                      {trimRefusal(r, profile) && (
                        <span className="be-stopval" style={{ color: "var(--warn)" }} title="The engine refuses this row's TRIM for this reason, before any I/O.">
                          Refused: {trimRefusal(r, profile)}
                        </span>
                      )}
                      <label title="Block-size mix at any queue depth: sizes with shares, e.g. 4k:70,64k:30. The row's Block size must be the largest size (set automatically). Shares add up to 100; above QD1 each size appears once. Not on sequential rows. fio bssplit.">
                        Sizes <input className="be-in" style={{ width: 120 }} placeholder="4k:70,64k:30" defaultValue={sizeMixText(r.size_mix)} onBlur={(e) => { const m = parseSizeMix(e.target.value); setRow(r.id, { size_mix: m, bs: m && m.length ? Math.max(...m.map((l) => l.bs)) : r.bs }); }} disabled={disabled} />
                      <InfoTip {...BENCH_HELP.blockMix} />
                      </label>
                      <label title="Burst: after every N requests the next one waits the Delay (QD1 blocking rows only; fio thinktime_blocks).">
                        Burst <NumCell v={r.burst} onChange={(n) => setRow(r.id, { burst: n })} w={48} ph="–" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.burst} />
                      </label>
                      <label title="Delay after each burst, in microseconds (fio thinktime).">
                        Delay µs <NumCell v={r.burst_delay_us} onChange={(n) => setRow(r.id, { burst_delay_us: n })} w={54} ph="–" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.burstDelay} />
                      </label>
                      <label title="Fresh random data per write: this percentage of each write buffer is replaced before every write. QD1 blocking path only; random or unique write patterns.">
                        Refill % <NumCell v={r.refill_pct} onChange={(n) => setRow(r.id, { refill_pct: n != null ? Math.min(100, n) : undefined })} w={48} ph="0" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.freshData} />
                      </label>
                      <label title="Warm each write's source in the CPU cache before the send. Default: on for Linux. On Windows, on only when every request size in the row is 1 MiB or larger.">
                        Warm source <select className="be-in" value={r.warm_source == null ? "default" : r.warm_source ? "on" : "off"} onChange={(e) => setRow(r.id, { warm_source: e.target.value === "default" ? undefined : e.target.value === "on" })} disabled={disabled}>
                          <option value="default">OS default</option>
                          <option value="on">on</option>
                          <option value="off">off</option>
                        </select>
                      <InfoTip {...BENCH_HELP.warmSource} />
                      </label>
                      <label title="Arrival pattern for a rate cap: fixed interval (default) or Poisson, exponential gaps with the same mean (fio rate_process=poisson). Needs a rate cap.">
                        Arrivals <select className="be-in" value={r.arrival ?? "fixed"} onChange={(e) => setRow(r.id, { arrival: e.target.value === "poisson" ? "poisson" : undefined })} disabled={disabled}>
                          <option value="fixed">fixed</option>
                          <option value="poisson">Poisson</option>
                        </select>
                      <InfoTip {...BENCH_HELP.arrival} />
                      </label>
                      <label title="Write buffer compressibility % (fio buffer_compress_percentage)">
                        Compress % <NumCell v={r.compress_pct} onChange={(n) => setRow(r.id, { compress_pct: n != null ? Math.min(100, n) : undefined })} w={48} ph="0" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.compressPct} />
                      </label>
                      <label title="Write buffer dedupe % (fio dedupe_percentage)">
                        Dedupe % <NumCell v={r.dedupe_pct} onChange={(n) => setRow(r.id, { dedupe_pct: n != null ? Math.min(100, n) : undefined })} w={48} ph="0" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.dedupePct} />
                      </label>
                      <label title="Test files for this row: the test size is split over this many files and each worker uses its own (worker i on file i mod count). Empty = one file. Created test files only.">
                        Files <NumCell v={r.file_count} onChange={(n) => setRow(r.id, { file_count: n != null && n >= 1 ? Math.round(n) : undefined })} w={44} ph="1" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.fileCount} />
                      </label>
                      <label title="Think time between I/Os in µs (fio thinktime)">
                        Think µs <NumCell v={r.think_us} onChange={(n) => setRow(r.id, { think_us: n })} w={54} ph="0" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.thinkUs} />
                      </label>
                      <label title="Failed requests this test tolerates before it stops (error budget). Empty = stop on the first. Flagged in the result, never a headline. Refused on a raw device.">
                        Error budget <NumCell v={r.error_budget} onChange={(n) => setRow(r.id, { error_budget: n })} w={56} ph="0" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.errorBudget} />
                      </label>
                      {latencyTargetRefusal(r) && (
                        <span className="be-stopval" style={{ color: "var(--warn)" }} title="A latency target is not a run control in MapIO. The engine refuses this row until the target is cleared.">
                          Refused: {latencyTargetRefusal(r)}
                          <button className="be-ic" title="Remove the latency target from this row; it then runs without one" onClick={() => set({ rows: profile.rows.map((x) => (x.id === r.id ? clearLatencyTarget(x) : x)) })} disabled={disabled}>
                            Clear
                          </button>
                        </span>
                      )}
                      {profile.sync_q1 && r.qd === 1 && <label title="Flush every N writes; available only on the blocking QD1 path">
                        Fsync N <NumCell v={r.fsync_every} onChange={(n) => setRow(r.id, { fsync_every: n })} w={50} ph="–" disabled={disabled} />
                      <InfoTip {...BENCH_HELP.flushEvery} />
                      </label>}
                      <label className="be-wide" title="Replay a recorded I/O trace (fio iolog v2/v3 or blkparse text) instead of the pattern. The name is a file in MapIO's trace folder (the 'traces' folder in its data folder), never a full path. One thread; the row's block size must be the trace's request size; test files only.">
                        Replay
                        <span className="be-ctl">
                          <input className="be-text" style={{ width: 150 }} value={r.replay_trace ?? ""} placeholder="name in traces folder" disabled={disabled} onChange={(e) => setTrace(r.id, { replay_trace: e.target.value || undefined })} />
                          <span className="be-unit">x</span><NumCell v={r.replay_scale} onChange={(n) => setRow(r.id, { replay_scale: n })} w={44} ph="1" disabled={disabled} />
                          <span className="be-unit">idle cap ms</span><NumCell v={r.replay_idle_cap_ms} onChange={(n) => setRow(r.id, { replay_idle_cap_ms: n })} w={50} ph="–" disabled={disabled} />
                        </span>
                      <InfoTip {...BENCH_HELP.traceReplay} />
                      </label>
                      <label className="be-wide" title="Record every request this pass submits to this fio iolog v3 file (fio can read it too). The name is a new file in MapIO's trace folder, never a full path; an existing file is never overwritten.">
                        Record <input className="be-text" style={{ width: 150 }} value={r.record_trace ?? ""} placeholder="new name in traces folder" disabled={disabled} onChange={(e) => setTrace(r.id, { record_trace: e.target.value || undefined })} />
                      <InfoTip {...BENCH_HELP.traceRecord} />
                      </label>
                      {rowTraceBlock(r) && (
                        <span className="be-stopval" style={{ color: "var(--warn)" }} title="The run does not start until this is fixed.">
                          Refused: {rowTraceBlock(r)}
                          {r.trace_pending && (
                            <button className="be-ic" title="These trace names are the ones you want: allow this row to run with them" onClick={() => setTrace(r.id, {})} disabled={disabled}>
                              Confirm
                            </button>
                          )}
                        </span>
                      )}
                    </div>
                  </td>
                </tr>
              )}
              </Fragment>
            ))}
            {dropLine(profile.rows.length)}
          </tbody>
        </table>
        {!profile.rows.length && <div className="dim be-empty">No tests yet. Load a profile above, add a test, or generate a sweep.</div>}
      </div>

      <div className="be-btns">
        <button className="btn" disabled={disabled} onClick={() => setShowSweep((v) => !v)}>
          {showSweep ? "Hide sweep builder" : "+ Generate a sweep…"}
        </button>
        <button className="btn" disabled={disabled || !profile.rows.length} onClick={() => set({ rows: [] })}>
          Clear all
        </button>
      </div>

      {showSweep && (
        <div className="be-sweep">
          <div className="dk-sub">Sweep: one test for every combination of the lists below (comma separated; leave a list empty to use one value)</div>
          <div className="be-row">
            <label>
              Access
              <select value={sw.seq} onChange={(e) => setSw({ ...sw, seq: e.target.value })} disabled={disabled}>
                <option value="random">Random</option>
                <option value="seq">Sequential</option>
              </select>
            </label>
            <label className="grow">
              Block sizes
              <input value={sw.bs} onChange={(e) => setSw({ ...sw, bs: e.target.value })} placeholder="4K, 64K, 1M" disabled={disabled} />
            </label>
            <label className="grow">
              Queue depths
              <input value={sw.qd} onChange={(e) => setSw({ ...sw, qd: e.target.value })} placeholder="1, 4, 16, 64, 256" disabled={disabled} />
            </label>
            <label>
              Threads
              <input value={sw.th} onChange={(e) => setSw({ ...sw, th: e.target.value })} placeholder="1" style={{ width: 70 }} disabled={disabled} />
            </label>
            <label className="grow">
              Read %
              <input value={sw.rd} onChange={(e) => setSw({ ...sw, rd: e.target.value })} placeholder="100, 70, 0" disabled={disabled} />
            </label>
            <button
              className="btn"
              disabled={disabled}
              onClick={() => {
                const rows = sweep(row({ seq: sw.seq === "seq", bs: 4096 }), parseList(sw.bs), parseNums(sw.qd).filter((x) => x >= 1), parseNums(sw.th).filter((x) => x >= 1), parseNums(sw.rd).filter((x) => x <= 100));
                if (!rows.length) return flash("Nothing to add.");
                if (rows.length > 400) return flash(`That would be ${rows.length} tests; the limit is 400.`);
                set({ rows: [...profile.rows, ...rows] });
                flash(`Added ${rows.length} tests.`);
              }}
            >
              Add {(() => {
                const bs = parseList(sw.bs);
                const qd = parseNums(sw.qd).filter((x) => x >= 1);
                const th = parseNums(sw.th).filter((x) => x >= 1);
                const rd = parseNums(sw.rd).filter((x) => x <= 100);
                return (bs.length || 1) * (qd.length || 1) * (th.length || 1) * (rd.length || 1);
              })()}{" "}
              tests
            </button>
          </div>
        </div>
      )}
      </section>
    </div>
  );
}
