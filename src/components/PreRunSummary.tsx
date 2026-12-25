import { writeLine, type PreRunSummary as Summary } from "../preRunSummary";
import "../preRunSummary.css";

/**
 * What this benchmark is about to do, read before the Start button and the write confirmation.
 * Display only: it takes one data object, has no controls, and knows nothing about whether Start is allowed.
 */
export function PreRunSummary({ summary }: { summary: Summary }) {
  const w = summary.writes;
  const rows: [string, string][] = [
    ["Target", summary.target],
    ["Profile", summary.profileName],
    ["Workload", summary.workload],
    ["Duration", summary.duration],
    ["Setup writes", summary.setupWrites],
    ["Permissions", summary.permissions],
    ["Engine", summary.engine],
    ["Unavailable engines", summary.unavailableEngines],
    ["Cache mode", summary.cache],
    ["CPU pinning", summary.affinity],
    ["Passes", summary.passes],
    ["Headline", summary.headline],
    ["Data pattern", summary.pattern],
  ];
  return (
    <section className="prs" aria-label="Before you start: what this run will do">
      <div className="dk-sub">Before you start</div>
      <dl className="prs-grid">
        {rows.map(([k, v]) => (
          <div key={k} className="prs-item">
            <dt>{k}</dt>
            <dd>{v}</dd>
          </div>
        ))}
        <div className="prs-item prs-write">
          <dt>Data written (estimate)</dt>
          <dd>
            <b>{writeLine(w)}</b>
            <span className="prs-basis">{w.basis}</span>
          </dd>
        </div>
      </dl>
      {summary.notes.length > 0 && (
        <ul className="prs-notes">
          {summary.notes.map((n) => (
            <li key={n}>{n}</li>
          ))}
        </ul>
      )}
    </section>
  );
}
