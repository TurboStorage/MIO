import { gaps } from "../benchmarks/consumer/workloads";
import { useEffect, useState } from "react";
import { api, type EraseChoice, type RawTargetCfg } from "../api";
import { useBenchmark } from "../BenchmarkContext";
import { DEFAULT_LOW_SECS, DEFAULT_MIN_MBPS, DEFAULT_RECOVERY_GAPS_S, parseDpSettings, parseDpWriteSettings, type DpPlan } from "../driveProfile";
import DriveProfileView from "./DriveProfileView";
import EraseConfirmLock from "./EraseConfirmLock";
import ErasePicker from "./ErasePicker";
import { chosenErase } from "../eraseChoice";
import { useEraseOptions } from "../useEraseOptions";
import { InfoTip } from "./InfoTip";
import { confirmEnabled, confirmToken, initialPurgeConfirm, type PurgeConfirmState } from "../purgeConfirm";
import { diskName } from "../hostOs";
import { useRawIdentity } from "../useRawIdentity";

/** Connects the drive profile view to the shared BenchmarkContext job owner: plan, confirm, run, live samples, result. */
const STATES = ["", "purged", "trimmed_empty", "trimmed_after_fill", "filled_valid", "dirty_steady"];
/** Seed of the quiet time after the secure erase, in seconds. */
const DEFAULT_SETTLE_S = 120;

export default function DriveProfilePanel({ target, active = true, disk }: { target: string; active?: boolean; disk?: { disk_number: number; model: string; serial: string } }) {
  const { dpRunning: running, dpLive: live, dpStatus: status, dpResult: result, dpMarkdown: markdown, dpNote: note, startDriveProfile, requestStop } = useBenchmark();
  const [fills, setFills] = useState(2);
  const [overrunText, setOverrunText] = useState("0");
  const [recovery, setRecovery] = useState(false);
  const [writeQd, setWriteQd] = useState(8);
  const [fullPass, setFullPass] = useState(false);
  const [budget, setBudget] = useState("");
  const [gapsText, setGapsText] = useState(DEFAULT_RECOVERY_GAPS_S.join(", "));
  const [minText, setMinText] = useState(String(DEFAULT_MIN_MBPS));
  const [lowText, setLowText] = useState(String(DEFAULT_LOW_SECS));
  const [settleText, setSettleText] = useState(String(DEFAULT_SETTLE_S));
  const [qd1Probe, setQd1Probe] = useState(false);
  const [startState, setStartState] = useState("");
  const [powerLog, setPowerLog] = useState("");
  const [rawOn, setRawOn] = useState(!!disk);
  const [rawDisk, setRawDisk] = useState(disk ? String(disk.disk_number) : "");
  const [rawConfirm, setRawConfirm] = useState<PurgeConfirmState>(initialPurgeConfirm);
  const rawToken = confirmToken(rawConfirm);
  const [rawPurge, setRawPurge] = useState(true);
  const diskNo = /^\d+$/.test(rawDisk.trim()) ? Number(rawDisk.trim()) : null;
  // The serial is not entered by hand: it is read from the drive, shown below and sent with the run, which refuses any other drive.
  const rawIdent = useRawIdentity(rawOn ? diskNo : null);
  const erases = useEraseOptions(rawOn && rawPurge && !running ? diskNo : null, rawIdent?.serial);
  const [pickedErase, setPickedErase] = useState<EraseChoice | null>(null);
  const erase = chosenErase(erases.offer, pickedErase);
  const eraseMissing = rawOn && rawPurge && !erase;
  const raw: RawTargetCfg | null = rawOn && diskNo != null ? { disk_number: diskNo, serial: rawIdent?.serial ?? "", confirm_token: rawToken, purge_first: rawPurge, ...(rawPurge && erase ? { erase } : {}) } : null;
  const rawIncomplete = rawOn && (raw == null || !rawIdent);
  // The quiet time is shown, and so checked and sent, only when the secure erase runs first.
  const settleShown = rawOn && rawPurge;
  const checked = parseDpSettings(gapsText, minText, lowText);
  const written = parseDpWriteSettings(overrunText, settleShown ? settleText : null);
  const settings = { recovery_full_pass: fullPass, max_profile_gib: budget ? Number(budget) : undefined, write_qd: writeQd, ...checked.settings, ...written.settings };
  const settingsError = budget && (!Number.isSafeInteger(Number(budget)) || Number(budget) < 1) ? "Use a positive whole GiB limit." : checked.error ?? written.error;
  // The lock starts again when the raw disk or the erase changes: one confirmation is for one drive and one erase.
  useEffect(() => {
    setRawConfirm(initialPurgeConfirm);
  }, [rawDisk, rawIdent?.serial, pickedErase]);
  const [plan, setPlan] = useState<DpPlan | null>(null);
  const [planErr, setPlanErr] = useState<string | null>(null);

  useEffect(() => {
    if ((!target && !rawOn) || running || !active || rawIncomplete) return;
    let alive = true;
    setPlan(null);
    setPlanErr(null);
    if (settingsError) {
      setPlanErr(settingsError);
      return;
    }
    api.driveProfilePlan(target, fills, recovery, raw, settings).then(
      (p) => alive && setPlan(p),
      (e) => alive && setPlanErr(String(e)),
    );
    return () => {
      alive = false;
    };
    // The settings object is rebuilt each render; its inputs are the text states listed here.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target, fills, recovery, running, active, rawOn, rawIncomplete, diskNo, rawIdent?.serial, rawToken, rawPurge, erase, writeQd, budget, fullPass, gapsText, minText, lowText, overrunText, settleText]);

  const start = (token: string) => startDriveProfile(target, fills, startState || null, token, recovery, qd1Probe, powerLog.trim().replace(/^"|"$/g, "") || null, raw, settings);

  return (
    <div>
      {!running && !result && (
        <>
          <div className="dp-knobs">
            <label>
              <span>Fills</span>
              <select value={fills} onChange={(e) => setFills(Number(e.target.value))}>
                <option value={1}>1 (exploratory)</option>
                <option value={2}>2 (profile)</option>
                <option value={3}>3</option>
              </select>
            </label>
            <label>
              <span>
                <span>Write past capacity (%)</span>{" "}
                <InfoTip title="Write past capacity" text="Keeps writing this share of one pass past the drive's user capacity, starting again at the beginning, to show the spare-area tail. A percent (12.5) or a fraction of one pass (1/8, 1/16)." />
              </span>
              <input type="text" inputMode="decimal" value={overrunText} onChange={(e) => setOverrunText(e.target.value)} size={5} aria-label="Write past capacity in percent" />
            </label>
            <label>Write limit (GiB)
              <input type="number" min={1} placeholder="Plan only" value={budget} onChange={e => setBudget(e.target.value)}/>
            </label>
            <label>1 MiB write depth
              <select value={writeQd} onChange={e => setWriteQd(Number(e.target.value))}>
                {[1,2,3,4,8].map(q => <option key={q} value={q}>QD{q}{q === 1 ? " · consumer" : q === 8 ? " · original" : ""}</option>)}
              </select>
            </label>
            <label className="dp-chk" title="After the fills: idle for each recovery gap, and after each gap write until the speed drops again (at most one more pass). Shows how much cache came back and whether the drive recovered.">
              <input type="checkbox" checked={recovery} onChange={(e) => setRecovery(e.target.checked)} /> Then test cache recovery
            </label>
            {recovery && <label className="dp-chk"><input type="checkbox" checked={fullPass} onChange={e => setFullPass(e.target.checked)}/>Finish a full write pass before each subsequent idle gap</label>}
            {recovery && (
              <label title="Idle gaps after the fills, in seconds, separated by commas. Default 30, 60, 300, 1800 (30 s, 1 min, 5 min, 30 min).">
                <span>Recovery gaps (s)</span>
                <select aria-label="Recovery schedule" value="" onChange={e => setGapsText(e.target.value)}>
                  <option value="" disabled>Choose schedule</option>
                  {Object.entries(gaps).map(([name, list]) => <option key={name} value={list.join(", ")}>{name} · {list.length} bursts</option>)}
                </select>
                <input type="text" value={gapsText} onChange={(e) => setGapsText(e.target.value)} size={22} aria-label="Recovery gaps in seconds" />
              </label>
            )}
            <div className="dp-wide dp-stall" title="Stall stop: the run stops when the speed stays under this speed for the window below. Default 5 MB/s for 60 s, a stall guard rather than a speed bar.">
              <span>Stall stop under</span>
              <input type="text" value={minText} onChange={(e) => setMinText(e.target.value)} size={5} aria-label="Stall speed in MB/s" />
              <span>MB/s for</span>
              <input type="text" value={lowText} onChange={(e) => setLowText(e.target.value)} size={5} aria-label="Stall window in seconds" />
              <span>s</span>
            </div>
            <label className="dp-chk" title="Run a concurrent QD1 4 KiB random-read probe against written bytes during the fill.">
              <input type="checkbox" checked={qd1Probe} onChange={(e) => setQd1Probe(e.target.checked)} /> QD1 4K read probe during fill
            </label>
            <label className="dp-chk dp-wide" title="Writes the whole disk, not a file on a volume. The disk must be unpartitioned (RAW); MapIO holds it for the run (offline on Windows, an exclusive open on Linux). Everything on it is destroyed.">
              <input type="checkbox" checked={rawOn} onChange={(e) => setRawOn(e.target.checked)} /> Raw whole disk (destroys everything on it)
            </label>
            {rawOn && (
              <>
                <label>
                  <span>Disk number</span>
                  <input type="text" value={rawDisk} onChange={(e) => setRawDisk(e.target.value)} placeholder="disk number" size={10} aria-label="Disk number" />
                </label>
                <div className="dp-wide dp-id">
                  <span className="dim">{rawIdent ? `${rawIdent.model}, serial ${rawIdent.serial}` : "drive identity appears once the number is read"}</span>
                </div>
                <label className="dp-chk" title="Erases the drive before the fills, so the run starts from an empty drive and is recorded as purged.">
                  <input type="checkbox" checked={rawPurge} onChange={(e) => setRawPurge(e.target.checked)} /> Erase the drive first
                </label>
                {settleShown && (
                  <label>
                    <span>
                      <span>Quiet after erase (s)</span>{" "}
                      <InfoTip title="Quiet after erase" text="A drive can go on working after it reports the erase done. MapIO reads a few blocks and the drive's logs every 10 s and starts the fill once it has seen no sign of work for this long. At the time limit (30 minutes or more) it starts anyway and marks the result. Work that slows no reads and moves no log value cannot be seen." />
                    </span>
                    <input type="text" inputMode="numeric" value={settleText} onChange={(e) => setSettleText(e.target.value)} size={6} aria-label="Quiet time after the erase in seconds" />
                  </label>
                )}
              </>
            )}
            <label>
              <span>Power log</span>
              <input type="text" value={powerLog} onChange={(e) => setPowerLog(e.target.value)} placeholder="optional path to a power log" size={28} />
            </label>
            <label className="dp-span2">
              <span>Drive state before the run</span>
              <select value={startState} onChange={(e) => setStartState(e.target.value)}>
                {STATES.map((s) => (
                  <option key={s} value={s}>{s ? s.replaceAll("_", " ") : "not recorded (labelled state unknown)"}</option>
                ))}
              </select>
            </label>
          </div>
        </>
      )}
      {rawOn && rawPurge && diskNo != null && !running && !result && (
        <div className="dp-erase"><ErasePicker id="drive-profile" value={erases} picked={pickedErase} onPick={setPickedErase} /></div>
      )}
      {rawOn && !running && !result && (
        <EraseConfirmLock id="drive-profile-raw" value={rawConfirm} onChange={setRawConfirm} disabled={running} drive={`${diskName(rawDisk || "?")}${rawIdent ? ` (${rawIdent.model}, serial ${rawIdent.serial})` : ""}`} />
      )}
      {planErr && !running && <p role="alert">{planErr}</p>}
      <DriveProfileView target={target} engineAvailable plan={plan} live={live} status={status} running={running} result={result} markdown={markdown} onStart={start} startReady={!rawOn || (confirmEnabled(rawConfirm) && !eraseMissing)} onStop={() => void requestStop()} />
      {note && <p className="dim">{note}</p>}
    </div>
  );
}
