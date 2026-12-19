// Shows a captured PNG with Save and Copy. Opened by the top bar Screenshot button and Ctrl+Shift+S (App.tsx).
import { useEffect, useState } from "react";
import { copyPngToClipboard } from "../export/screenshot";
import { saveFile } from "../export/save";
import "./ScreenshotDialog.css";

export interface ScreenshotDialogProps {
  blob: Blob;
  name: string;
  onClose: () => void;
}

export default function ScreenshotDialog({ blob, name, onClose }: ScreenshotDialogProps) {
  const [url, setUrl] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);

  useEffect(() => {
    const next = URL.createObjectURL(blob);
    setUrl(next);
    return () => URL.revokeObjectURL(next);
  }, [blob]);

  // Escape closes the dialog like every other modal here (the App-level Escape handler does not cover this one).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const save = async () => {
    try {
      const bytes = new Uint8Array(await blob.arrayBuffer());
      const outcome = await saveFile(name, bytes, "image/png");
      if (outcome.status === "saved") setMessage(`Saved to ${outcome.path}`);
      else if (outcome.status === "downloaded") setMessage(`Downloaded ${outcome.name}`);
      else setMessage(null);
    } catch (error) {
      setMessage(`Could not save: ${error instanceof Error ? error.message : String(error)}`);
    }
  };

  const copy = async () => {
    try {
      await copyPngToClipboard(blob);
      setMessage("Copied to the clipboard.");
    } catch (error) {
      setMessage(`Could not copy (${error instanceof Error ? error.message : String(error)}). Use Save instead.`);
    }
  };

  return (
    <div className="scrim" role="presentation" onClick={onClose}>
      <div className="shot-dialog glass strong" role="dialog" aria-modal="true" aria-label="Screenshot" onClick={(e) => e.stopPropagation()}>
        <div className="shot-head">
          <b>Screenshot</b>
          <span className="dim small">{name}</span>
        </div>
        <div className="shot-preview">{url && <img src={url} alt="Screenshot of the current view" />}</div>
        <div className="shot-foot">
          <span className="shot-message small" role="status">{message ?? ""}</span>
          <div className="shot-actions">
            <button className="btn" type="button" onClick={copy}>Copy image</button>
            <button className="btn primary" type="button" onClick={save}>Save PNG</button>
            <button className="btn ghost" type="button" onClick={onClose}>Close</button>
          </div>
        </div>
      </div>
    </div>
  );
}
