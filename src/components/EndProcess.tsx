import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../api";
import { fmtBytes } from "../format";

export interface Victim {
  pid: number;
  name: string;
  /** Video or RAM it holds, shown so you know what you get back. */
  mem?: number;
}

/**
 * Asks before ending programs. Windows cannot take memory back from a running program, so freeing video memory
 * or RAM from a hung program means ending it. Anything it has not saved is lost.
 */
/** Names the backend refuses to end, fetched once. Until it arrives nothing is offered; if it cannot be fetched the
 * dialog offers every name and the backend's own check still refuses the protected ones. */
let protectedNames: Promise<Set<string>> | null = null;
function loadProtected(): Promise<Set<string>> {
  protectedNames ??= api
    .protectedProcesses()
    .then((l) => new Set(l.map((n) => n.toLowerCase())))
    .catch(() => {
      protectedNames = null;
      return new Set<string>();
    });
  return protectedNames;
}
const isBlocked = (name: string, prot: Set<string>) => {
  const n = name.trim().toLowerCase();
  return !n || n.startsWith("pid ") || prot.has(n);
};

export default function EndDialog({ victims: all, what, onClose }: { victims: Victim[]; what: "video memory" | "memory"; onClose: () => void }) {
  const [prot, setProt] = useState<Set<string> | null>(null);
  useEffect(() => {
    let alive = true;
    loadProtected().then((p) => alive && setProt(p));
    return () => {
      alive = false;
    };
  }, []);
  const blocked = prot ? all.filter((v) => isBlocked(v.name, prot)) : [];
  const [left, setLeft] = useState<Victim[] | null>(null);
  const victims = left ?? (prot ? all.filter((v) => !isBlocked(v.name, prot)) : []);
  const [busy, setBusy] = useState(false);
  const [errs, setErrs] = useState<string[]>([]);
  const [done, setDone] = useState(false);
  const closeTimer = useRef<number | undefined>(undefined);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !busy) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
      clearTimeout(closeTimer.current);
    };
  }, [busy, onClose]);
  const total = victims.reduce((a, v) => a + (v.mem ?? 0), 0);
  const go = async () => {
    setBusy(true);
    const e: string[] = [];
    const failed: Victim[] = [];
    for (const v of victims) {
      try {
        await api.endProcess(v.pid, v.name);
      } catch (x) {
        e.push(String(x));
        failed.push(v);
      }
    }
    // A retry only goes after the ones that are still running.
    setLeft(failed);
    setErrs(e);
    setBusy(false);
    if (!e.length) {
      setDone(true);
      clearTimeout(closeTimer.current);
      closeTimer.current = window.setTimeout(onClose, 900);
    }
  };
  return createPortal(
    <div className="axc-modal" onClick={busy ? undefined : onClose}>
      <div className="axc-modal-in glass strong end-dlg" onClick={(e) => e.stopPropagation()} role="alertdialog" aria-modal="true" aria-label="End programs">
        <h3>{done ? "Ended" : !prot ? "Checking…" : victims.length === 0 ? "Nothing here can be ended" : victims.length === 1 ? `End ${victims[0].name}?` : `End ${victims.length} processes?`}</h3>
        {victims.length > 0 && <p className="dim">
          Releasing {what} requires ending the program{victims.length > 1 ? "s" : ""}. Anything not saved in {victims.length > 1 ? "them" : "it"} is lost.
          {total > 0 ? ` You get back about ${fmtBytes(total)} of ${what}.` : ""}
        </p>}
        <ul className="end-list mono">
          {victims.slice(0, 12).map((v) => (
            <li key={v.pid}>
              {v.name} · pid {v.pid}
              {v.mem ? ` · ${fmtBytes(v.mem)}` : ""}
            </li>
          ))}
          {victims.length > 12 && <li className="dim">and {victims.length - 12} more</li>}
        </ul>
        {blocked.length > 0 && (
          <p className="dim end-blocked">
            {blocked.length === 1 ? `${blocked[0].name} is` : `${blocked.length} processes (${[...new Set(blocked.map((b) => b.name))].slice(0, 3).join(", ")}) are`} protected or
            {blocked.length === 1 ? " its" : " their"} name is unknown. MapIO will not end {blocked.length === 1 ? "it" : "them"}; doing so could disrupt the system or log you out.
          </p>
        )}
        {errs.map((e, i) => (
          <div key={i} className="br-err">
            {e}
          </div>
        ))}
        {done && <div className="end-ok">Ended.</div>}
        <div className="end-btns">
          <button className="btn" onClick={onClose} disabled={busy}>
            {errs.length ? "Close" : "Cancel"}
          </button>
          {!done && victims.length > 0 && (
            <button className="btn end-go" onClick={go} disabled={busy}>
              {busy ? "Ending…" : victims.length === 1 ? "End it" : `End all ${victims.length}`}
            </button>
          )}
        </div>
      </div>
    </div>,
    document.body
  );
}
