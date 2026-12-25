import { PURGE_CONFIRM_WORD, PURGE_SLIDER_MAX, slideDone, slidePurgeConfirm, typePurgeWord, wordTyped, type PurgeConfirmState } from "../purgeConfirm";
import "./EraseConfirmLock.css";

/**
 * The one confirmation for every whole-drive write (purge, raw benchmark writes, drive profile fill, sector-size change):
 * type ERASE exactly, slide the slider to its end, then the parent's action button becomes available. Controlled: the
 * parent holds the state (see purgeConfirm.ts) and sends confirmToken() only once both steps are done.
 */
export default function EraseConfirmLock({ id, value, onChange, drive, disabled = false }: { id: string; value: PurgeConfirmState; onChange: (next: PurgeConfirmState) => void; drive: string; disabled?: boolean }) {
  const typed = wordTyped(value);
  const done = slideDone(value);
  const status = disabled ? "Locked while a job runs." : !typed ? `Type ${PURGE_CONFIRM_WORD} to start.` : !done ? "Slide to the end to continue." : "Both steps done. Press the action button to continue.";
  return (
    <div className="erase-lock" role="group" aria-label={`Confirm the write to ${drive}`}>
      <label className="erase-lock-step" htmlFor={`${id}-word`}>
        <span className="erase-lock-label">1. Type {PURGE_CONFIRM_WORD} (case-sensitive)</span>
        <input
          id={`${id}-word`}
          type="text"
          placeholder={PURGE_CONFIRM_WORD}
          value={value.typed}
          disabled={disabled}
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => onChange(typePurgeWord(value, e.target.value))}
        />
      </label>
      <label className="erase-lock-step" htmlFor={`${id}-slide`}>
        <span className="erase-lock-label">2. Slide to the end</span>
        <input
          id={`${id}-slide`}
          className="erase-lock-slider"
          type="range"
          min={0}
          max={PURGE_SLIDER_MAX}
          step={1}
          value={value.slid}
          aria-valuenow={value.slid}
          aria-valuemin={0}
          aria-valuemax={PURGE_SLIDER_MAX}
          aria-label={`Slide to confirm the write to ${drive}`}
          disabled={disabled || !typed}
          onChange={(e) => onChange(slidePurgeConfirm(value, Number(e.target.value)))}
        />
      </label>
      <p className="erase-lock-status" aria-live="polite">
        {status}
      </p>
    </div>
  );
}
