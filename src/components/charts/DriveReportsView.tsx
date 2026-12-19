import { useState } from "react";
import { api } from "../../api";

type Pct = { metric: string; unit: string; count: number; min: number; p10: number; p25: number; p50: number; p75: number; p90: number; p95: number; p99: number; max: number };
type ArchiveEntry = { label: string; model?: string | null; serial?: string | null; capacity_gb?: number | null };
type ArchiveReport = { entry_count: number; entries: ArchiveEntry[]; metrics: Pct[] };
type Delta = { metric: string; unit: string; fresh?: number | null; used?: number | null; delta?: number | null; ratio?: number | null };
type FvU = { fresh_label: string; used_label: string; fresh_state: string; used_state: string; comparable: boolean; caveats: string[]; metrics: Delta[] };

const num = (v: number | null | undefined, d = 1) => (v == null || !Number.isFinite(v) ? "n/a" : v.toFixed(d));
const lines = (s: string) => s.split(/\r?\n/).map((x) => x.trim().replace(/^"|"$/g, "")).filter(Boolean);

/** Archive percentile report (many drive-profile drive_profile.json files) and Fresh vs Used (two drive_profile.json files). */
export default function DriveReportsView() {
  const [paths, setPaths] = useState("");
  const [rep, setRep] = useState<ArchiveReport | null>(null);
  const [repErr, setRepErr] = useState<string | null>(null);
  const [fresh, setFresh] = useState("");
  const [used, setUsed] = useState("");
  const [fvu, setFvu] = useState<FvU | null>(null);
  const [fvuErr, setFvuErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const runArchive = async () => {
    setBusy(true); setRepErr(null); setRep(null);
    try { setRep((await api.archivePercentileReport(lines(paths))) as ArchiveReport); }
    catch (e) { setRepErr(String(e)); }
    finally { setBusy(false); }
  };
  const runFvu = async () => {
    setBusy(true); setFvuErr(null); setFvu(null);
    try { setFvu((await api.compareFreshVsUsed(fresh.trim().replace(/^"|"$/g, ""), used.trim().replace(/^"|"$/g, ""))) as FvU); }
    catch (e) { setFvuErr(String(e)); }
    finally { setBusy(false); }
  };

  return (
    <div className="drive-reports">
      <section className="dr-section">
        <div className="dk-sub">Archive percentile report</div>
        <p className="dim">One drive-profile <code>drive_profile.json</code> path (or a folder of them) per line. Each is read as one drive; the report gives the spread across them.</p>
        <textarea className="inp dr-input" rows={4} value={paths} onChange={(e) => setPaths(e.target.value)} placeholder="C:\path\to\profile-run\drive_profile.json" aria-label="Drive profile result paths" />
        <div className="dr-actions">
          <button className="btn primary" disabled={busy || lines(paths).length === 0} onClick={runArchive}>Build report</button>
          {rep && <span className="dim">{rep.entry_count} drive{rep.entry_count === 1 ? "" : "s"}</span>}
        </div>
        {repErr && <div className="dim" role="alert">{repErr}</div>}
        {rep && (
          <div className="dr-scroll">
            <table className="dk-table dr-table">
              <thead><tr><th>Metric</th><th>n</th><th>min</th><th>p10</th><th>p25</th><th>p50</th><th>p75</th><th>p90</th><th>p95</th><th>p99</th><th>max</th></tr></thead>
              <tbody>
                {rep.metrics.map((m) => (
                  <tr key={m.metric}>
                    <td>{m.metric} ({m.unit})</td><td>{m.count}</td>
                    {[m.min, m.p10, m.p25, m.p50, m.p75, m.p90, m.p95, m.p99, m.max].map((v, i) => <td key={i}>{num(v)}</td>)}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      <section className="dr-section">
        <div className="dk-sub">Fresh vs used</div>
        <p className="dim">Two drive-profile <code>drive_profile.json</code> paths: the same model fresh (purged) and used.</p>
        <input className="inp dr-input" value={fresh} onChange={(e) => setFresh(e.target.value)} placeholder="Fresh drive_profile.json" aria-label="Fresh result path" />
        <input className="inp dr-input" value={used} onChange={(e) => setUsed(e.target.value)} placeholder="Used drive_profile.json" aria-label="Used result path" />
        <div className="dr-actions">
          <button className="btn primary" disabled={busy || !fresh.trim() || !used.trim()} onClick={runFvu}>Compare</button>
          {fvu && <span className="dim">{fvu.fresh_label} ({fvu.fresh_state}) vs {fvu.used_label} ({fvu.used_state}){fvu.comparable ? "" : ": not comparable"}</span>}
        </div>
        {fvuErr && <div className="dim" role="alert">{fvuErr}</div>}
        {fvu && fvu.caveats.map((c, i) => <div key={i} className="dim">{c}</div>)}
        {fvu && (
          <div className="dr-scroll">
            <table className="dk-table dr-table">
              <thead><tr><th>Metric</th><th>Fresh</th><th>Used</th><th>Delta</th><th>Ratio</th></tr></thead>
              <tbody>
                {fvu.metrics.map((m) => (
                  <tr key={m.metric}><td>{m.metric} ({m.unit})</td><td>{num(m.fresh)}</td><td>{num(m.used)}</td><td>{num(m.delta)}</td><td>{num(m.ratio, 2)}</td></tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  );
}
