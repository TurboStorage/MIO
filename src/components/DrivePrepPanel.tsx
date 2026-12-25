import { useEffect, useState } from "react";
import { api, type DrivePrepInfo, type EraseChoice } from "../api";
import { fmtBytes } from "../format";
import { fmtDuration } from "../driveProfile";
import { confirmToken, initialPurgeConfirm, type PurgeConfirmState } from "../purgeConfirm";
import { chosenErase, experimentalNote, KEEP_POWERED } from "../eraseChoice";
import { useEraseOptions } from "../useEraseOptions";
import { ON_LINUX, diskName } from "../hostOs";
import EraseConfirmLock from "./EraseConfirmLock";
import ErasePicker from "./ErasePicker";

type Filesystem = "ext4" | "NTFS" | "exFAT" | "FAT32";
const FILESYSTEMS: Filesystem[] = ON_LINUX ? ["ext4", "NTFS", "exFAT", "FAT32"] : ["NTFS", "exFAT", "FAT32"];

export function DrivePrepPanel({
  diskNumber,
  diskModel,
  diskSerial,
  diskSize,
  disabled = false,
  onDone,
}: {
  diskNumber: number;
  diskModel: string;
  diskSerial: string;
  diskSize?: number;
  disabled?: boolean;
  onDone: (assignedLetter?: string | null) => void;
}) {
  const [info, setInfo] = useState<DrivePrepInfo | null>(null);
  const [infoError, setInfoError] = useState<string | null>(null);
  const [mode, setMode] = useState<"format" | "clean" | "erase">("format");
  const [fs, setFs] = useState<Filesystem>(FILESYSTEMS[0]);
  const [label, setLabel] = useState("MapIO-Test");
  const [letter, setLetter] = useState("");
  const [confirm, setConfirm] = useState<PurgeConfirmState>(initialPurgeConfirm);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<{ kind: "ok" | "err"; text: string; details?: string[]; note?: string | null } | null>(null);
  const [progress, setProgress] = useState<string | null>(null);
  const [pickedErase, setPickedErase] = useState<EraseChoice | null>(null);

  useEffect(() => {
    setConfirm(initialPurgeConfirm);
    setStatus(null);
    setInfo(null);
    setInfoError(null);
    let active = true;
    void api
      .drivePrepInfo(diskNumber, diskSerial)
      .then((res) => { if (active) setInfo(res); })
      .catch((err) => { if (active) setInfoError(String(err)); });
    return () => { active = false; };
  }, [diskNumber, diskSerial]);

  const name = diskName(diskNumber);
  const effectiveSerial = diskSerial || info?.serial || "";
  const otherDisk = !!info?.serial && !!diskSerial && info.serial.trim() !== diskSerial.trim();
  const effectiveModel = (!otherDisk && info?.model) || diskModel;
  const effectiveSize = (!otherDisk && info?.size) || diskSize || 0;
  const blockedSystem = !otherDisk && !!info?.is_boot_system_paging;
  const erases = useEraseOptions(mode === "erase" && !blockedSystem && !otherDisk ? diskNumber : null, effectiveSerial);
  const erase = chosenErase(erases.offer, pickedErase);
  const unlocked = (mode !== "erase" || !!erase) && !infoError && !otherDisk && !blockedSystem && !!effectiveSerial && !!confirmToken(confirm);

  const runErase = async (choice: EraseChoice, token: string) => {
    setProgress("Starting");
    const stopListening = await api.onSecureErase(setProgress).catch(() => null);
    try {
      const done = await api.secureErase(diskNumber, effectiveSerial, choice, token);
      setStatus({
        kind: "ok",
        text: `${done.label} finished in ${fmtDuration(done.seconds)}. ${KEEP_POWERED} The next benchmark on this drive first waits until the drive is quiet.`,
        details: done.details,
        note: done.experimental,
      });
      onDone(null);
    } catch (err) {
      setStatus({ kind: "err", text: String(err) });
    } finally {
      stopListening?.();
      setConfirm(initialPurgeConfirm);
      setProgress(null);
    }
  };

  const runAction = async () => {
    const token = confirmToken(confirm);
    if (!token || !effectiveSerial || infoError || blockedSystem || otherDisk) return;
    setBusy(true);
    setStatus(null);
    if (mode === "erase") {
      if (erase) await runErase(erase, token);
      setBusy(false);
      return;
    }
    try {
      const res =
        mode === "clean"
          ? await api.drivePrepClean(diskNumber, effectiveSerial, token)
          : await api.drivePrepFormat(
              diskNumber,
              effectiveSerial,
              fs,
              label,
              letter.trim() || null,
              token,
            );
      setConfirm(initialPurgeConfirm);
      setStatus({ kind: "ok", text: res.message });
      onDone(res.assigned_letter);
    } catch (err) {
      setStatus({ kind: "err", text: String(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <details className="bw-subpanel" style={{ marginTop: "var(--sp-3)" }} open>
      <summary style={{ cursor: "pointer", fontWeight: 600 }}>
        Drive prep — {name} ({effectiveModel})
      </summary>
      <div style={{ display: "grid", gap: "var(--sp-2)", marginTop: "var(--sp-2)" }}>
        <div className="dim small mono">
          {effectiveSize ? fmtBytes(effectiveSize) : "Size unknown"} · serial {effectiveSerial || "unknown"}
          {info ? (info.has_formatted_volume ? " · has volume(s)" : " · unformatted / RAW") : ""}
        </div>

        {infoError && <div className="br-err">{infoError}</div>}
        {otherDisk && <div className="br-err">{name} now reports another serial. Refresh the drive list and pick the drive again.</div>}
        {blockedSystem && (
          <div className="br-err">
            Blocked for safety: {name} is the system disk, is in use, or reports no serial, so it cannot be wiped or formatted by MapIO.
          </div>
        )}

        {!blockedSystem && (
          <>
            <div className="seg" role="group" aria-label="Drive preparation action" style={{ width: "fit-content" }}>
              <button type="button" className={mode === "format" ? "on" : ""} disabled={busy || disabled} onClick={() => { setMode("format"); setConfirm(initialPurgeConfirm); }}>
                Initialize GPT &amp; Format
              </button>
              <button type="button" className={mode === "clean" ? "on" : ""} disabled={busy || disabled} onClick={() => { setMode("clean"); setConfirm(initialPurgeConfirm); }}>
                Make RAW (Clean disk)
              </button>
              <button type="button" className={mode === "erase" ? "on" : ""} disabled={busy || disabled} onClick={() => { setMode("erase"); setConfirm(initialPurgeConfirm); }}>
                Erase drive
              </button>
            </div>

            {mode === "format" && (
              <div className="be-row" style={{ flexWrap: "wrap", gap: "var(--sp-3)" }}>
                <label>
                  Filesystem{" "}
                  <select value={fs} disabled={busy || disabled} onChange={(e) => setFs(e.target.value as Filesystem)}>
                    {FILESYSTEMS.map((name) => <option key={name} value={name}>{name}</option>)}
                  </select>
                </label>
                <label>
                  Volume label{" "}
                  <input className="be-in" value={label} disabled={busy || disabled} maxLength={32} onChange={(e) => setLabel(e.target.value)} placeholder="MapIO-Test" />
                </label>
                {!ON_LINUX && <label>
                  Drive letter{" "}
                  <input className="be-in mono" style={{ width: 52 }} value={letter} disabled={busy || disabled} maxLength={2} onChange={(e) => setLetter(e.target.value.toUpperCase())} placeholder="auto" />
                </label>}
              </div>
            )}

            {mode === "erase" && <ErasePicker id={`drive-prep-${diskNumber}`} value={erases} picked={pickedErase} onPick={(next) => { setPickedErase(next); setConfirm(initialPurgeConfirm); }} disabled={busy || disabled} />}

            <div className="br-err">
              DESTROYS ALL DATA on {name} ({effectiveModel}, serial {effectiveSerial || "unknown"}). {mode === "erase"
                ? `MapIO checks the serial again, refuses a system disk or a disk with a mounted volume, and holds the disk ${ON_LINUX ? "with an exclusive open" : "offline"} while the erase runs. It cannot be stopped once it starts.`
                : `MapIO re-checks the serial and refuses boot/system/paging drives before running ${ON_LINUX ? "the system's disk tools" : "diskpart"}.`}
            </div>

            <EraseConfirmLock
              id={`drive-prep-${diskNumber}`}
              value={confirm}
              onChange={setConfirm}
              drive={name}
              disabled={busy || disabled}
            />

            <div style={{ display: "flex", gap: "var(--sp-2)", alignItems: "center" }}>
              <button type="button" className="btn" disabled={busy || disabled || !unlocked} onClick={() => void runAction()}>
                {busy
                  ? "Working…"
                  : mode === "clean"
                    ? `Make ${name} RAW`
                    : mode === "erase"
                      ? `Erase ${name}`
                    : `Format ${name} as ${fs}`}
              </button>
              {progress && <span className="small" role="status">{progress}</span>}
              {status && (
                <span className={status.kind === "err" ? "br-err" : "dim small"} role="status">
                  {status.text}
                </span>
              )}
            </div>
            {/* The label stands once: at the erase type while that erase has it, else here with the finished erase. */}
            {status?.note && !(mode === "erase" && experimentalNote(erases.offer, erase)) && <p className="erase-experimental">{status.note}</p>}
            {!!status?.details?.length && (
              <details className="erase-pick-details">
                <summary>Technical details</summary>
                <ul>{status.details.map((line, i) => <li key={i}>{line}</li>)}</ul>
              </details>
            )}
          </>
        )}
      </div>
    </details>
  );
}
