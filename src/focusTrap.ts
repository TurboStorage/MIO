// Focus trap for every modal dialog (aria-modal="true": dialog and alertdialog alike). One document-level keydown
// handler keeps Tab inside the topmost open modal, pulls focus in when it lands outside, and hands focus back to the
// last element outside the modals when the last modal closes.

const FOCUSABLE =
  'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';

/** The topmost open modal: the last one in document order, since a modal opened later sits on top of the others. */
export function pickTopmost<T>(modals: readonly T[]): T | undefined {
  return modals[modals.length - 1];
}

/**
 * Where a Tab press moves inside a modal with `count` focusable items; `current` is the focused item's index, or -1 when
 * focus is outside the modal. Returns the index to focus, or null to let the browser move focus normally.
 */
export function nextFocusTarget(count: number, current: number, shift: boolean): number | null {
  if (count === 0) return null;
  if (current < 0) return shift ? count - 1 : 0;
  if (!shift && current === count - 1) return 0;
  if (shift && current === 0) return count - 1;
  return null;
}

const modalsIn = (doc: Document) => [...doc.querySelectorAll<HTMLElement>('[aria-modal="true"]')];

function focusablesIn(dialog: HTMLElement): HTMLElement[] {
  return [...dialog.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
    (el) => !el.closest('[aria-hidden="true"]') && el.getAttribute("aria-disabled") !== "true",
  );
}

/** Installs the trap on `doc`. Returns the function that removes it. */
export function installFocusTrap(doc: Document = document): () => void {
  let lastOutside: HTMLElement | null = null;
  let wasOpen = false;

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Tab") return;
    const dialog = pickTopmost(modalsIn(doc));
    if (!dialog) return;
    const items = focusablesIn(dialog);
    if (!items.length) {
      event.preventDefault();
      if (!dialog.hasAttribute("tabindex")) dialog.tabIndex = -1;
      dialog.focus();
      return;
    }
    const active = doc.activeElement as HTMLElement | null;
    const target = nextFocusTarget(items.length, active ? items.indexOf(active) : -1, event.shiftKey);
    if (target !== null) {
      event.preventDefault();
      items[target].focus();
    }
  };

  const onFocusIn = (event: FocusEvent) => {
    const dialog = pickTopmost(modalsIn(doc));
    const target = event.target;
    if (target instanceof HTMLElement && !dialog?.contains(target)) lastOutside = target;
  };

  // Opening: if the dialog did not place focus inside itself, move it to the first item. Closing: restore the opener.
  const onMutation = () => {
    const dialog = pickTopmost(modalsIn(doc));
    if (dialog && !dialog.contains(doc.activeElement)) focusablesIn(dialog)[0]?.focus();
    if (!dialog && wasOpen) {
      // Clear the record before focusing: the focus call fires focusin, which records the opener again, and clearing
      // afterwards would wipe that record and leave the next close with nothing to return to.
      const opener = lastOutside;
      lastOutside = null;
      if (opener?.isConnected) opener.focus();
    }
    wasOpen = dialog !== undefined;
  };

  doc.addEventListener("keydown", onKeyDown, true);
  doc.addEventListener("focusin", onFocusIn, true);
  const observer = new MutationObserver(onMutation);
  observer.observe(doc.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["aria-modal"] });
  return () => {
    doc.removeEventListener("keydown", onKeyDown, true);
    doc.removeEventListener("focusin", onFocusIn, true);
    observer.disconnect();
  };
}
