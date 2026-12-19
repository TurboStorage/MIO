/**
 * The three-step purge confirmation: type ERASE exactly, slide the slider fully to its end, then Confirm.
 * Pure, so the component and the node test share one rule. The backend checks its own identity gates; this only
 * decides when the Confirm button may be pressed.
 */
export const PURGE_CONFIRM_WORD = "ERASE";
export const PURGE_SLIDER_MAX = 100;

export interface PurgeConfirmState {
  /** The text box contents. Case-sensitive, no trimming. */
  typed: string;
  /** The slider position, 0 to PURGE_SLIDER_MAX. */
  slid: number;
}

export const initialPurgeConfirm: PurgeConfirmState = { typed: "", slid: 0 };

/** Typing a different text sends the slider back to its start; the slide must come after the word. Same text keeps the slide. */
export function typePurgeWord(state: PurgeConfirmState, typed: string): PurgeConfirmState {
  if (typed === state.typed) return state;
  return { typed, slid: 0 };
}

/** Moves the slider, clamped to its range. */
export function slidePurgeConfirm(state: PurgeConfirmState, value: number): PurgeConfirmState {
  const clamped = Math.min(PURGE_SLIDER_MAX, Math.max(0, Math.round(Number.isFinite(value) ? value : 0)));
  return { ...state, slid: clamped };
}

export function wordTyped(state: PurgeConfirmState): boolean {
  return state.typed === PURGE_CONFIRM_WORD;
}

/** True only when the slider has been dragged (or moved by key) to its end. */
export function slideDone(state: PurgeConfirmState): boolean {
  return state.slid >= PURGE_SLIDER_MAX;
}

/** Confirm is enabled only when both steps are done. */
export function confirmEnabled(state: PurgeConfirmState): boolean {
  return wordTyped(state) && slideDone(state);
}

/** The token a whole-drive write sends to the backend: ERASE once both steps are done, otherwise null (nothing is sent). */
export function confirmToken(state: PurgeConfirmState): string | null {
  return confirmEnabled(state) ? PURGE_CONFIRM_WORD : null;
}
