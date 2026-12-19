import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import App from "./App";
import CellAssistant from "./components/CellAssistant";
import { CellWindowMainBridge, CellWindowProxyProvider } from "./CellWindowBridge";

export function MainCellHost() {
  const [detached, setDetached] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let alive = true;
    const subscription = listen("cell-window-closed", () => { if (alive) setDetached(false); });
    return () => { alive = false; void subscription.then((unlisten) => unlisten()); };
  }, []);
  const popOut = () => {
    setError("");
    void invoke("assistant_open_window").then(() => setDetached(true)).catch((reason) => setError(`Could not open Cell window: ${String(reason)}`));
  };
  return <CellWindowMainBridge><App /><div style={{ display: detached ? "none" : undefined }}><CellAssistant onPopOut={"__TAURI_INTERNALS__" in window ? popOut : undefined} /></div>{error && <div role="alert" className="cell-window-error">{error}</div>}</CellWindowMainBridge>;
}

export function DetachedCellHost() {
  const [error, setError] = useState("");
  return <CellWindowProxyProvider><CellAssistant detached onDock={() => void invoke("assistant_close_window").catch((reason) => setError(`Could not dock Cell: ${String(reason)}`))} />{error && <div role="alert" className="cell-window-error">{error}</div>}</CellWindowProxyProvider>;
}
