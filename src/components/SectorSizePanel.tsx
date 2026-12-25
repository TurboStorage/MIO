import { useEffect, useState } from "react";
import { api } from "../api";
import type { DiskFrame, FormatMarker, SectorChangeReport, SectorState } from "../types";
import { ON_LINUX } from "../hostOs";
import EraseConfirmLock from "./EraseConfirmLock";
import { PURGE_CONFIRM_WORD, confirmEnabled, initialPurgeConfirm, type PurgeConfirmState } from "../purgeConfirm";
import { KEEP_POWERED } from "../eraseChoice";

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
            {m.model || "A drive"} (serial ending {m.serial.slice(-4)}) was left {ON_LINUX ? "held" : "offline"} after{" "}
            {m.kind === "sanitize" ? "a Sanitize that may have run" : m.kind === "format" ? "a secure erase that may have changed its sector size" : "a secure erase or Sanitize (its marker cannot be read)"}
            . {ON_LINUX ? "Do not use it until MapIO's check has passed." : "Do not set it online yourself: MapIO's check decides."}
          </span>
          <button className="btn primary" disabled={busy !== null} onClick={() => verify(m.serial)} title="Rescans the disk, checks its serial and sector size against the drive's own Identify data (and, after a Sanitize, the Sanitize Status log). Only a pass gives the disk back and removes the marker.">
            {busy === m.serial ? "Checking…" : ON_LINUX ? "Verify" : "Verify and bring online"}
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
  const [notRead, setNotRead] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const [busy, setBusy] = useState(false);
  const [report, setReport] = useState<SectorChangeReport | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [pending, setPending] = useState<{ lbaf: number; label: string } | null>(null);
  const [erase, setErase] = useState<PurgeConfirmState>(initialPurgeConfirm);
  useEffect(() => {
    setState(null);
    setNotRead(null);
    setPending(null);
    setErase(initialPurgeConfirm);
    if (!d.serial) return;
    let alive = true;
    // Linux has no sector size change, so a rejection there is not about the drive.
    api.sectorChangeState(d.n, d.serial).then((a) => alive && setState(a)).catch((e) => alive && !ON_LINUX && setNotRead(String(e)));
    return () => {
      alive = false;
    };
  }, [d.serial, d.n, tick]);
  if (!state) {
    return notRead ? (
      <div className="dk-box small dim" style={{ marginBottom: "var(--sp-2)" }}>Sector size not read. {notRead}</div>
    ) : null;
  }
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
          {busy && <span className="dim">working: this can take several minutes…</span>}
          <button className="btn" disabled={busy || state.lbaf === 0} onClick={() => setPending({ lbaf: 0, label: "512-byte" })}>512-byte</button>
          <button className="btn" disabled={busy || state.lbaf === 1} onClick={() => setPending({ lbaf: 1, label: "4096-byte" })}>4096-byte</button>
        </div>
      </div>
      {pending && (
        <div className="be-row" style={{ gap: "var(--sp-2)", flexDirection: "column", alignItems: "stretch" }}>
          <span>
            Change {d.model} (drive {d.n}, serial {d.serial}) to {pending.label} sectors? MapIO sets the disk offline and runs an NVMe secure erase (user data) that also sets the new sector size, so all data on the drive is gone. It then checks the new size and brings it back online. Type {PURGE_CONFIRM_WORD} and slide to the end to confirm.
          </span>
          <EraseConfirmLock id="sector-size" value={erase} onChange={setErase} disabled={busy} drive={`drive ${d.n} (serial ${d.serial})`} />
          <div style={{ display: "flex", gap: "var(--sp-2)" }}>
            <button className="btn primary" disabled={busy || !confirmEnabled(erase)} onClick={() => go(pending.lbaf)}>Erase and change</button>
            <button className="btn" onClick={() => { setPending(null); setErase(initialPurgeConfirm); }}>Cancel</button>
          </div>
        </div>
      )}
      {report && (
        <div className="small dim">
          Changed {report.from_bytes} → {report.to_bytes}-byte sectors, verified and online. {KEEP_POWERED}
          <ul>{report.log.map((l, i) => <li key={i}>{l}</li>)}</ul>
        </div>
      )}
      {err && <div className="small" style={{ color: "var(--danger-text)" }}>{err}</div>}
    </div>
  );
}
