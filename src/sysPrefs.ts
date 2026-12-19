import type { SysAlerts, SysFrame } from "./types";
import { fmtBytes } from "./format";

const PIN_KEY = "mapio.pinnedProcs";
const ALERT_KEY = "mapio.sysAlerts";

export const DEFAULT_SYS_ALERTS: SysAlerts = {
  enabled: true,
  toast: true,
  ramPct: 90,
  vramPct: 90,
  gpuTempC: 85,
  procGrowthMb: 512,
};

export function loadPinned(): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(PIN_KEY) ?? "[]");
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

export function savePinned(list: string[]) {
  const uniq = [...new Set(list.map((s) => s.trim()).filter(Boolean))];
  try {
    localStorage.setItem(PIN_KEY, JSON.stringify(uniq));
  } catch {
    /* storage unavailable */
  }
  window.dispatchEvent(new CustomEvent("mapio-pinned", { detail: uniq }));
}

export function togglePinned(name: string): string[] {
  const cur = loadPinned();
  const next = cur.includes(name) ? cur.filter((x) => x !== name) : [...cur, name];
  savePinned(next);
  return next;
}

export function loadSysAlerts(): SysAlerts {
  try {
    const v = JSON.parse(localStorage.getItem(ALERT_KEY) ?? "null");
    if (v && typeof v === "object") return { ...DEFAULT_SYS_ALERTS, ...v };
  } catch {
    /* default */
  }
  return { ...DEFAULT_SYS_ALERTS };
}

export function saveSysAlerts(cfg: SysAlerts) {
  try {
    localStorage.setItem(ALERT_KEY, JSON.stringify(cfg));
  } catch {
    /* storage unavailable */
  }
  window.dispatchEvent(new CustomEvent("mapio-sys-alerts", { detail: cfg }));
}

export interface ActiveSysAlert {
  id: string;
  kind: "ram" | "vram" | "temp" | "growth";
  text: string;
}

export function evaluateSysAlerts(sys: SysFrame[], cfg: SysAlerts): ActiveSysAlert[] {
  if (!cfg.enabled || !sys.length) return [];
  const last = sys[sys.length - 1];
  const out: ActiveSysAlert[] = [];

  if (cfg.ramPct > 0 && last.ram.total > 0) {
    const pct = (last.ram.in_use / last.ram.total) * 100;
    if (pct >= cfg.ramPct) {
      out.push({ id: "ram", kind: "ram", text: `RAM at ${pct.toFixed(0)}% (${fmtBytes(last.ram.in_use)} / ${fmtBytes(last.ram.total)})` });
    }
  }

  for (const g of last.gpus) {
    if (cfg.vramPct > 0 && g.vram_total > 0) {
      const pct = (g.dedicated_used / g.vram_total) * 100;
      if (pct >= cfg.vramPct) {
        out.push({ id: `vram:${g.luid}`, kind: "vram", text: `${g.name} VRAM at ${pct.toFixed(0)}% (${fmtBytes(g.dedicated_used)} / ${fmtBytes(g.vram_total)})` });
      }
    }
    if (cfg.gpuTempC > 0 && g.temp_c != null && g.temp_c >= cfg.gpuTempC) {
      out.push({ id: `temp:${g.luid}`, kind: "temp", text: `${g.name} temperature ${g.temp_c.toFixed(0)}°C (limit ${cfg.gpuTempC}°C)` });
    }
  }

  if (cfg.procGrowthMb > 0 && sys.length >= 2) {
    const targetT = last.t - 60_000;
    let old: SysFrame | null = null;
    for (let i = sys.length - 2; i >= 0; i--) {
      if (sys[i].t <= targetT) {
        old = sys[i];
        break;
      }
    }
    if (old) {
      const sumBy = (f: SysFrame) => {
        const m = new Map<string, number>();
        for (const p of f.procs) m.set(p.name, (m.get(p.name) ?? 0) + p.working_set);
        return m;
      };
      const nowM = sumBy(last);
      const oldM = sumBy(old);
      const limitBytes = cfg.procGrowthMb * 1024 * 1024;
      let worstName = "";
      let worstDelta = 0;
      for (const [n, ws] of nowM) {
        const prev = oldM.get(n) ?? 0;
        const d = prev > 0 ? ws - prev : 0;
        if (d >= limitBytes && d > worstDelta) {
          worstDelta = d;
          worstName = n;
        }
      }
      if (worstName) {
        out.push({ id: `growth:${worstName}`, kind: "growth", text: `${worstName} grew +${fmtBytes(worstDelta)} in the last minute` });
      }
    }
  }

  return out;
}

export type SysRange = "10m" | "30m" | "1h" | "6h" | "24h";
export const SYS_RANGES: [SysRange, string, number][] = [
  ["10m", "Live 10m", 600],
  ["30m", "Live 30m", 1800],
  ["1h", "1h", 3600],
  ["6h", "6h", 21600],
  ["24h", "24h", 86400],
];
