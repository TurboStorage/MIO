import { useEffect, useState } from "react";
import { api } from "../api";
import type { DiskFrame, FormatMarker, SectorChangeReport, SectorState } from "../types";
import EraseConfirmLock from "./EraseConfirmLock";
import { PURGE_CONFIRM_WORD, confirmEnabled, initialPurgeConfirm, type PurgeConfirmState } from "../purgeConfirm";

/** Drives MapIO left after a Format or Sanitize that nobody has verified, each with the Verify and bring online button. */
export function FormatMarkersBar() {
  const [marks, setMarks] = useState<FormatMarker[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const load = () => api.formatMarkers().then(setMarks).catch(() => setMarks([]));
  useEffect(() => {
    load();
  }, []);
  if (!marks.length && !msg) return null;
  const verify = (serial: string) => {
    setBusy(serial);
    setMsg(null);
    api
      .verifyAndBringOnline(serial)
      .then((t) => setMsg(t))
      .catch((e) => setMsg(String(e)))
      .finally(() => {
        setBusy(null);
        load();
      });
  };
  return (
    <div className="dk-box" role="status" style={{ marginBottom: "var(--sp-2)" }}>
      {marks.map((m) => (
        <div key={m.serial} className="be-row" style={{ gap: "var(--sp-2)", alignItems: "center" }}>
          <span>
            {m.model || "A drive"} (serial ending {m.serial.slice(-4)}) was left offline after{" "}
            {m.kind === "sanitize" ? "a Sanitize that may have run" : m.kind === "format" ? "a Format that may have changed its sector size" : "a Format or Sanitize (its marker cannot be read)"}
            . Do not set it online yourself: MapIO's check decides.
          </span>
          <button className="btn primary" disabled={busy !== null} onClick={() => verify(m.serial)} title="Rescans the disk, checks its serial and sector size against the drive's own Identify data (and, after a Sanitize, the Sanitize Status log). Only a pass brings it online and removes the marker.">
            {busy === m.serial ? "Checking…" : "Verify and bring online"}
          </button>
        </div>
      ))}
      {msg && <div className="small dim">{msg}</div>}
    </div>
  );
}

/** "Change sector size (LBA format)" for the chosen drive (never the system disk; the drive's ERASE confirmation is required): the same path the PTS purge uses (offline guard, Format, verify, bring online). */
export function SectorSizePanel({ d }: { d: DiskFrame }) {
  const [state, setState] = useState<SectorState | null>(null);
  const [tick, setTick] = useState(0);
  const [busy, setBusy] = useState(false);
  const [report, setReport] = useState<SectorChangeReport | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [pending, setPending] = useState<{ lbaf: number; label: string } | null>(null);
  const [erase, setErase] = useState<PurgeConfirmState>(initialPurgeConfirm);
  useEffect(() => {
    setState(null);
    setPending(null);
    setErase(initialPurgeConfirm);
    if (!d.serial) return;
    let alive = true;
    api.sectorChangeState(d.n, d.serial).then((a) => alive && setState(a)).catch(() => {});
    return () => {
      alive = false;
    };
  }, [d.serial, d.n, tick]);
  if (!state) return null;
  const go = (lbaf: number) => {
    setPending(null);
    setErase(initialPurgeConfirm);
    setBusy(true);
    setErr(null);
    setReport(null);
    api
      .changeSectorSize(d.n, d.serial, PURGE_CONFIRM_WORD, lbaf)
      .then(setReport)
      .catch((e) => setErr(String(e)))
      .finally(() => {
        setBusy(false);
        setTick((n) => n + 1);
      });
  };
  return (
    <div className="dk-box" style={{ marginBottom: "var(--sp-2)" }}>
      <div className="be-row" style={{ gap: "var(--sp-2)", alignItems: "center" }}>
        <b>Change sector size (LBA format)</b>
        <span className="dim">now LBA format {state.lbaf} ({state.bytes}-byte sectors)</span>
        <div style={{ display: "flex", gap: "var(--sp-2)", alignItems: "center", marginLeft: "auto" }}>
          {busy && <span className="dim">working: the Format can take several minutes…</span>}
          <button className="btn" disabled={busy || state.lbaf === 0} onClick={() => setPending({ lbaf: 0, label: "512-byte" })}>512-byte</button>
          <button className="btn" disabled={busy || state.lbaf === 1} onClick={() => setPending({ lbaf: 1, label: "4096-byte" })}>4096-byte</button>
        </div>
      </div>
      {pending && (
        <div className="be-row" style={{ gap: "var(--sp-2)", flexDirection: "column", alignItems: "stretch" }}>
          <span>
            Change {d.model} (drive {d.n}, serial {d.serial}) to {pending.label} sectors? MapIO sets the disk offline, formats it (a user-data Format, a logical erase: the drive's data is gone), checks the new size and brings it back online. Type {PURGE_CONFIRM_WORD} and slide to the end to confirm.
          </span>
          <EraseConfirmLock id="sector-size" value={erase} onChange={setErase} disabled={busy} drive={`drive ${d.n} (serial ${d.serial})`} />
          <div style={{ display: "flex", gap: "var(--sp-2)" }}>
            <button className="btn primary" disabled={busy || !confirmEnabled(erase)} onClick={() => go(pending.lbaf)}>Format now</button>
            <button className="btn" onClick={() => { setPending(null); setErase(initialPurgeConfirm); }}>Cancel</button>
          </div>
        </div>
      )}
      {report && (
        <div className="small dim">
          Changed {report.from_bytes} → {report.to_bytes}-byte sectors, verified and online.
          <ul>{report.log.map((l, i) => <li key={i}>{l}</li>)}</ul>
        </div>
      )}
      {err && <div className="small" style={{ color: "var(--danger-text)" }}>{err}</div>}
    </div>
  );
}
