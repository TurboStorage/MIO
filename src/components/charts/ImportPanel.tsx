// Import panel: parse other-tool results, persist normalized rows and source text in IndexedDB, and pass rows to Compare.
// Imported numbers remain separate from MapIO's own results; localStorage is only a legacy read fallback.
import { useCallback, useEffect, useRef, useState } from "react";
import { importedRowBytesPerSecond, isSafePublicationUrl, uniqueImportedRuns, type ImportedRun } from "../../charts/contracts";
import { loadImportedEvidence, loadLegacyImportedEvidence, saveImportedEvidence, sha256TextDigest } from "../../charts/imported-evidence-store";
import { importFile } from "../../import";
import "./import.css";

function PublicationReferenceView({ value }: { value: unknown }) {
  if (!value || typeof value !== "object") return null;
  const ref = value as Record<string, unknown>;
  const url = ref.url;
  const label = typeof ref.publication === "string" && ref.publication.trim()
    ? ref.publication
    : typeof url === "string" && url.trim() ? url : "Unverified publication reference";
  const locator = typeof ref.locator === "string" && ref.locator.trim() ? ref.locator : "";
  return (
    <div className="imp-meta">
      Publication: {isSafePublicationUrl(url)
        ? <a href={url} target="_blank" rel="noreferrer">{label}</a>
        : <span>{label} (link suppressed: invalid or non-HTTPS URL)</span>}
      {locator ? ` · ${locator}` : ""}
    </div>
  );
}

const fmt = (v: number | undefined, d = 1) => (v == null || !Number.isFinite(v) ? "-" : v >= 1000 ? Math.round(v).toLocaleString() : v.toFixed(d));
const bsLabel = (b: number) => (b <= 0 ? "-" : b >= 1048576 ? `${b / 1048576}M` : b >= 1024 ? `${b / 1024}K` : `${b}B`);

export default function ImportPanel({ onImported }: { onImported: (runs: ImportedRun[]) => void }) {
  const [runs, setRuns] = useState<ImportedRun[]>(loadLegacyImportedEvidence);
  const [errors, setErrors] = useState<{ id: number; text: string }[]>([]);
  const [over, setOver] = useState(false);
  const [persistenceError, setPersistenceError] = useState("");
  const [durableReady, setDurableReady] = useState(false);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const runsRef = useRef(runs);
  const cb = useRef(onImported);
  cb.current = onImported;
  const errId = useRef(0);

  useEffect(() => {
    runsRef.current = runs;
    cb.current(runs);
  }, [runs]);

  useEffect(() => {
    let active = true;
    void loadImportedEvidence().then((restored) => {
      if (active) {
        runsRef.current = restored;
        setRuns(restored);
      }
      if (active) setDurableReady(true);
    }).catch((e) => {
      if (active) {
        setPersistenceError(`Durable import storage is unavailable. ${e instanceof Error ? e.message : String(e)}`);
        setDurableReady(true);
      }
    });
    return () => { active = false; };
  }, []);

  const add = useCallback(async (files: FileList | File[]) => {
    if (busyRef.current || !durableReady) return;
    busyRef.current = true;
    setBusy(true);
    const ok: { run: ImportedRun; text: string }[] = [];
    const bad: { id: number; text: string }[] = [];
    try {
      for (const f of Array.from(files)) {
        try {
          const text = await f.text();
          const parsed = importFile(f.name, text);
          const digest = await sha256TextDigest(text);
          ok.push({ run: { ...parsed, source_digest: digest, source_status: "available_verified" }, text });
        } catch (e) {
          bad.push({ id: ++errId.current, text: e instanceof Error ? e.message : `${f.name}: ${String(e)}` });
        }
      }
      const unique = uniqueImportedRuns(runsRef.current, ok.map((item) => item.run));
      for (const duplicate of unique.duplicates) bad.push({ id: ++errId.current, text: `${duplicate.source_file}: duplicate result content was ignored; the existing import is retained.` });
      if (unique.added.length) {
        const newDigests = new Set(unique.added.map((run) => run.source_digest));
        const sources = ok.filter((item) => newDigests.has(item.run.source_digest)).map((item) => ({ digest: item.run.source_digest!, text: item.text }));
        const next = [...runsRef.current, ...unique.added];
        try {
          await saveImportedEvidence(next, sources);
          setPersistenceError("");
          runsRef.current = next;
          setRuns(next);
        } catch (error) {
          const message = `Imported metrics and original source were not saved; no new import was added. ${error instanceof Error ? error.message : String(error)}`;
          setPersistenceError(message);
          bad.push({ id: ++errId.current, text: message });
        }
      }
      setErrors((e) => [...e, ...bad]);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }, [durableReady]);

  return (
    <div className="imp">
      <div
        className={`imp-drop${over ? " over" : ""}`}
        onDragOver={(e) => { e.preventDefault(); setOver(true); }}
        onDragLeave={() => setOver(false)}
        onDrop={(e) => { e.preventDefault(); setOver(false); void add(e.dataTransfer.files); }}
      >
        <span>Drop MapIO CLI JSON (schema 3, format 2), storage tool results, PCMark, 3DMark, normalized AI suite v1, or normalized external result v1 JSON here. Original files are saved locally. Or</span>
        <input
          type="file"
          multiple
          disabled={busy || !durableReady}
          onChange={(e) => {
            if (e.target.files?.length) void add(e.target.files);
            e.target.value = "";
          }}
        />
      </div>
      {persistenceError && <div className="imp-err" role="status">{persistenceError}</div>}
      {errors.map((er) => (
        <div className="imp-err" key={er.id} role="status" aria-live="polite">
          <span>{er.text}</span>
          <button className="imp-btn" onClick={() => setErrors((x) => x.filter((y) => y.id !== er.id))}>Dismiss</button>
        </div>
      ))}
      {runs.length > 0 && <div className="imp-h">Imported runs ({runs.length}); kept separate from MapIO's own results</div>}
      {runs.map((r, i) => (
        <div className="imp-run" key={`${r.source_file}-${i}`}>
          <div className="imp-run-top">
            <span>
              <span className="imp-tool">{r.tool}</span> <span className="imp-meta">{r.version}</span> - {r.source_file}
            </span>
            <button className="imp-btn" onClick={() => {
              const next = runs.filter((_, j) => j !== i);
              void saveImportedEvidence(next).then(() => { runsRef.current = next; setRuns(next); setPersistenceError(""); }).catch((error) => setPersistenceError(`Imported evidence could not be removed durably: ${String(error)}`));
            }}>Remove</button>
          </div>
          {r.source_status === "unavailable" && <div className="imp-meta">Original source is unavailable; this older import cannot be reprocessed. Reimport the source file to retain it with the normalized result.</div>}
          <PublicationReferenceView value={r.publication} />
          {r.tool === "ai-benchmark-suite" && <table className="imp-table imp-ai-table">
            <thead><tr><th>Metric</th><th className="num">Value</th><th>Unit</th><th>Status</th><th>Scope</th><th>Workload</th><th>Evidence</th><th>Failures</th><th>Repeats</th></tr></thead>
            <tbody>{r.rows.map((w, k) => <tr key={k}>
              <td>{w.metric?.key || w.name}</td><td className="num">{fmt(w.metric?.value, 3)}</td><td>{w.metric?.unit || "-"}</td>
              <td>{w.metric?.status || "unverified"}</td><td>{w.metric?.scope === "confirmed_across_drives" ? "Confirmed across drives" : w.metric?.scope === "single_rig" ? "Single rig" : "-"}</td>
              <td>{w.comparison?.workload || "-"}</td><td>{w.metric?.evidence || "-"}</td><td>{w.metric?.failures?.join("; ") || "-"}</td>
              <td>{w.metric?.repeats?.map((v) => fmt(v, 3)).join(", ") || "-"}</td>
            </tr>)}</tbody>
          </table>}
          {r.tool !== "ai-benchmark-suite" && <table className="imp-table">
            <thead>
              <tr>
                <th>Row</th><th className="num">bs</th><th className="num">QD</th><th className="num">T</th>
                <th className="num">IOPS</th><th className="num">MB/s</th><th className="num">p50 us</th><th className="num">p99 us</th><th>Dist.</th>
              </tr>
            </thead>
            <tbody>
              {r.rows.slice(0, 50).map((w, k) => (
                <tr key={k}>
                  <td>{w.name}</td>
                  <td className="num">{bsLabel(w.bs)}</td>
                  <td className="num">{w.qd}</td>
                  <td className="num">{w.threads}</td>
                  <td className="num">{fmt(w.iops, 0)}</td>
                  <td className="num">{fmt(importedRowBytesPerSecond(r, w) / 1e6)}</td>
                  <td className="num">{fmt(w.p50_us)}</td>
                  <td className="num">{fmt(w.p99_us)}</td>
                  <td>{w.hist.length ? "yes" : "no"}</td>
                </tr>
              ))}
            </tbody>
          </table>
          }
          {r.rows.length > 50 && <div className="imp-meta">{r.rows.length - 50} more rows not shown.</div>}
          <ul className="imp-notes">{r.notes.map((n, k) => <li key={k}>{n}</li>)}</ul>
        </div>
      ))}
    </div>
  );
}
