import { CloseIcon } from "./Icons";
import { useEffect, useState } from "react";
import type { SysAlerts, SysFrame } from "../types";
import { evaluateSysAlerts, loadPinned, loadSysAlerts, saveSysAlerts, SYS_RANGES, togglePinned, type SysRange } from "../sysPrefs";

export function usePinned() {
  const [pinned, setPinned] = useState<string[]>(loadPinned);
  useEffect(() => {
    const onEv = (e: Event) => setPinned((e as CustomEvent<string[]>).detail ?? loadPinned());
    window.addEventListener("mapio-pinned", onEv);
    return () => window.removeEventListener("mapio-pinned", onEv);
  }, []);
  return { pinned, toggle: (name: string) => setPinned(togglePinned(name)) };
}

export function useSysAlerts() {
  const [cfg, setCfg] = useState<SysAlerts>(loadSysAlerts);
  useEffect(() => {
    const onEv = (e: Event) => setCfg((e as CustomEvent<SysAlerts>).detail ?? loadSysAlerts());
    window.addEventListener("mapio-sys-alerts", onEv);
    return () => window.removeEventListener("mapio-sys-alerts", onEv);
  }, []);
  const update = (patch: Partial<SysAlerts>) => {
    const next = { ...cfg, ...patch };
    setCfg(next);
    saveSysAlerts(next);
  };
  return { cfg, update };
}

export function SysTopBar({
  sys,
  range,
  onRange,
  mode,
  retentionHours = 24,
}: {
  sys: SysFrame[];
  range: SysRange;
  onRange: (r: SysRange) => void;
  mode: "memory" | "gpu";
  retentionHours?: number;
}) {
  const { cfg, update } = useSysAlerts();
  const [openCfg, setOpenCfg] = useState(false);
  const [dismissed, setDismissed] = useState<Set<string>>(() => new Set());
  const alerts = evaluateSysAlerts(sys, cfg).filter((a) => (mode === "memory" ? a.kind === "ram" || a.kind === "growth" : a.kind === "vram" || a.kind === "temp"));
  const activeIds = alerts.map((a) => a.id).join("|");
  useEffect(() => {
    const activeSet = new Set(activeIds ? activeIds.split("|") : []);
    setDismissed((prev) => {
      let changed = false;
      const next = new Set<string>();
      for (const id of prev) {
        if (activeSet.has(id)) next.add(id);
        else changed = true;
      }
      return changed ? next : prev;
    });
  }, [activeIds]);
  useEffect(() => {
    if (!openCfg) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpenCfg(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [openCfg]);
  const visible = alerts.filter((a) => !dismissed.has(a.id));
  const retLabel = retentionHours < 24 ? `${retentionHours} h` : `${Math.round(retentionHours / 24)} d`;

  return (
    <>
      <div className="sys-bar">
        <div className="seg" role="group" aria-label="History window">
          {SYS_RANGES.map(([k, lbl]) => (
            <button key={k} className={range === k ? "on" : ""} onClick={() => onRange(k)}>
              {lbl}
            </button>
          ))}
        </div>
        <span className="dim sys-ret">
          {range === "10m" || range === "30m" ? "1 s live buffer" : `10 s rollups from history.db (${retLabel} retention)`}
        </span>
        <button className={"btn" + (openCfg ? " active" : "")} onClick={() => setOpenCfg((o) => !o)} title="Configure Memory & GPU alert thresholds">
          Alerts {cfg.enabled ? (visible.length ? `(${visible.length})` : "on") : "off"}
        </button>
      </div>

      {openCfg && (
        <div className="dk-box sys-alert-cfg">
          <label className="ft-chk">
            <input type="checkbox" checked={cfg.enabled} onChange={(e) => update({ enabled: e.target.checked })} /> Enable alerts
          </label>
          <label className="ft-chk">
            <input type="checkbox" checked={cfg.toast} onChange={(e) => update({ toast: e.target.checked })} disabled={!cfg.enabled} /> Windows toast
          </label>
          {mode === "memory" ? (
            <>
              <label className="sys-num">
                RAM ≥
                <input type="number" min={0} max={100} value={cfg.ramPct} onChange={(e) => update({ ramPct: Math.max(0, Math.min(100, Number(e.target.value) || 0)) })} disabled={!cfg.enabled} />%
              </label>
              <label className="sys-num">
                Process growth ≥
                <input type="number" min={0} step={64} value={cfg.procGrowthMb} onChange={(e) => update({ procGrowthMb: Math.max(0, Number(e.target.value) || 0) })} disabled={!cfg.enabled} />
                MB/min
              </label>
            </>
          ) : (
            <>
              <label className="sys-num">
                VRAM ≥
                <input type="number" min={0} max={100} value={cfg.vramPct} onChange={(e) => update({ vramPct: Math.max(0, Math.min(100, Number(e.target.value) || 0)) })} disabled={!cfg.enabled} />%
              </label>
              <label className="sys-num">
                GPU temp ≥
                <input type="number" min={0} value={cfg.gpuTempC} onChange={(e) => update({ gpuTempC: Math.max(0, Number(e.target.value) || 0) })} disabled={!cfg.enabled} />
                °C
              </label>
            </>
          )}
        </div>
      )}

      {visible.length > 0 && (
        <div className="sys-alerts" role="alert">
          {visible.map((a) => (
            <div key={a.id} className="sys-alert-item">
              <span>⚠ {a.text}</span>
              <button className="btn" onClick={() => setDismissed((d) => new Set([...d, a.id]))} aria-label="Dismiss alert">
                <CloseIcon />
              </button>
            </div>
          ))}
        </div>
      )}
    </>
  );
}
