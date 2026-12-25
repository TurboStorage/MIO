import type { EraseChoice } from "../api";
import { chosenErase, experimentalNote } from "../eraseChoice";
import type { EraseOffer } from "../useEraseOptions";
import { fmtDuration } from "../driveProfile";
import "./ErasePicker.css";

/** What the chosen erase does, in one sentence. */
const WHAT: Record<EraseChoice, string> = {
  format: "Asks the drive to erase all user data. The drive keeps no log of it: MapIO checks the drive's answer and its settings, not the data itself.",
  format_crypto: "Asks the drive to replace the key its data is encrypted with. The drive keeps no log of it: MapIO checks the drive's answer and its settings, not the data itself.",
  sanitize_block: "Asks the drive to erase the flash that held user data. MapIO checks the drive's own log, not the flash itself.",
  sanitize_crypto: "Asks the drive to replace the key its data is encrypted with. MapIO checks the drive's own log, not the data itself.",
};

/** Picks one of the erases the drive offers, each by its real name. The commands are in the technical details. */
export default function ErasePicker({ id, value, picked, onPick, disabled = false }: { id: string; value: EraseOffer; picked: EraseChoice | null; onPick: (next: EraseChoice) => void; disabled?: boolean }) {
  const { offer, error } = value;
  if (error) return <p className="erase-pick-note danger" role="alert">{error}</p>;
  if (!offer) return <p className="erase-pick-note">Reading which erases the drive offers…</p>;
  const chosen = chosenErase(offer, picked);
  const option = offer.options.find((o) => o.id === chosen);
  const experimental = experimentalNote(offer, chosen);
  return (
    <div className="erase-pick">
      {option ? (
        <>
          <label className="erase-pick-choice" htmlFor={`${id}-erase`}>
            <span>Erase type</span>
            <select id={`${id}-erase`} value={option.id} disabled={disabled} onChange={(e) => onPick(e.target.value as EraseChoice)}>
              {offer.options.map((o) => <option key={o.id} value={o.id}>{o.label}</option>)}
            </select>
          </label>
          <p className="erase-pick-note">
            {WHAT[option.id]} {option.estimate_s != null ? `The drive estimates ${fmtDuration(option.estimate_s)}.` : "The drive gives no time estimate."}
          </p>
          {experimental && <p className="erase-experimental">{experimental}</p>}
        </>
      ) : (
        <p className="erase-pick-note danger" role="alert">MapIO cannot erase this drive.</p>
      )}
      {(option || offer.not_offered.length > 0) && (
        <details className="erase-pick-details">
          <summary>Technical details</summary>
          <ul>
            {offer.options.map((o) => <li key={o.id}>{o.label}: {o.command}</li>)}
            {offer.not_offered.map((line) => <li key={line}>{line}</li>)}
          </ul>
        </details>
      )}
    </div>
  );
}
