// Chromium reports this diagnostic when ResizeObserver notifications are deferred.
// Keep it in the UI log without presenting it as a failed view.
const DEFERRED_RESIZE_NOTIFICATIONS = "ResizeObserver loop completed with undelivered notifications.";

export function reportWindowError(
  event: Pick<ErrorEvent, "message" | "filename" | "lineno" | "colno" | "error">,
  log: (kind: string, message: string, notifyUi: boolean) => void,
) {
  const detail = `${event.message} @ ${event.filename}:${event.lineno}:${event.colno} ${event.error?.stack ?? ""}`;
  log("ERROR", detail, event.message !== DEFERRED_RESIZE_NOTIFICATIONS);
}
