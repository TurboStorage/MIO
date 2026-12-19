// Window-level navigation keys (App.tsx). A focused view (the map) may already have handled Backspace or
// Alt+Up on its own element; the window listener must then stay quiet, or one key press goes up two levels.

export type NavAction = "back" | "forward" | "up";

export function windowNavAction(
  ev: { key: string; altKey: boolean; defaultPrevented: boolean },
  typing: boolean,
): NavAction | null {
  if (typing) return null;
  if (ev.altKey && ev.key === "ArrowLeft") return "back";
  if (ev.altKey && ev.key === "ArrowRight") return "forward";
  if (ev.key === "Backspace" || (ev.altKey && ev.key === "ArrowUp")) return ev.defaultPrevented ? null : "up";
  return null;
}
