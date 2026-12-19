import { useState } from "react";
import { api } from "../api";
import type { TrimEffectResult } from "../types";

/**
 * Opt-in TRIM-effect check. Never part of a profile, a default or a quick run: it starts only when Run is pressed here.
 * It writes one test file in the folder, sends a TRIM over the whole file, waits, reads it back and removes the file.
 */
const LAYER_TEXT: Record<TrimEffectResult["layer"], string> = {
  os_file_level_trim: "Windows FSCTL_FILE_LEVEL_TRIM (the drive answers the read).",
  filesystem_hole_map: "Linux punched hole (the filesystem answers the read; the drive is not read).",
};

export default function TrimEffectPanel() {
  const [folder, setFolder] = useState("");
  const [sizeMb, setSizeMb] = useState(256);
  const [delayS, setDelayS] = useState(30);
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<TrimEffectResult | null>(null);
  const [error, setError] = useState<string | null>(null);

  const run = async () => {
    setRunning(true);
    setError(null);
    setResult(null);
    try {
      const r = await api.benchTrimEffect(folder.trim(), Math.round(sizeMb * 1048576), delayS);
      setResult(r);
    } catch (e) {
      setError(String(e));
    } finally {
      setRunning(false);
    }
  };

  const c = result?.counts;
  return (
    <div className="dk-box" style={{ display: "grid", gap: "var(--sp-2)" }}>
      <p className="dim small" style={{ margin: 0 }}>
        Writes one test file in the folder, sends a TRIM over it, waits, reads it back and removes it. Zeros or ones after a TRIM are not an erase claim.
      </p>
      <div style={{ display: "flex", gap: "var(--sp-3)", flexWrap: "wrap", alignItems: "center" }}>
        <label>
          Folder{" "}
          <input type="text" value={folder} placeholder="G:\mapio-tests" onChange={(e) => setFolder(e.target.value)} disabled={running} style={{ width: 260 }} />
        </label>
        <label>
          Size (MiB){" "}
          <input type="number" min={0} value={sizeMb} onChange={(e) => setSizeMb(Number(e.target.value))} disabled={running} style={{ width: 90 }} />
        </label>
        <label>
          Wait (s){" "}
          <input type="number" min={1} value={delayS} onChange={(e) => setDelayS(Number(e.target.value))} disabled={running} style={{ width: 70 }} />
        </label>
        <button className="btn primary" onClick={run} disabled={running || !folder.trim()}>
          {running ? "Running…" : "Run TRIM-effect check"}
        </button>
      </div>
      {error && <div role="alert" style={{ color: "var(--warn)" }}>{error}</div>}
      {result && c && (
        <div style={{ display: "grid", gap: "var(--sp-1)" }}>
          <div>
            Verdict: <strong>{result.verdict}</strong> · trim {result.trim_status}
            {result.ranges_processed != null ? ` (${result.ranges_processed} ranges)` : ""} · layer: {LAYER_TEXT[result.layer]}
          </div>
          <table className="mono small">
            <thead>
              <tr>
                <th>Blocks</th>
                <th>Zeros</th>
                <th>Ones</th>
                <th>Original</th>
                <th>Other</th>
              </tr>
            </thead>
            <tbody>
              <tr>
                <td>{c.blocks}</td>
                <td>{c.zeros}</td>
                <td>{c.ones}</td>
                <td>{c.original}</td>
                <td>{c.other}</td>
              </tr>
            </tbody>
          </table>
          <div className="dim small">
            File {result.size_bytes} bytes (asked {result.requested_bytes}); waited {result.waited_s.toFixed(1)} s
            {result.stopped_early ? " (stopped early)" : ""}. {result.note}
          </div>
        </div>
      )}
    </div>
  );
}
