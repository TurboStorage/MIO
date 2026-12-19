import type { BenchResult, BenchRun } from "../../types";
import { saveFile } from "../../export/save";
import { diagnoseRun, driveFingerprint, driftAssessment, profileFidelity, reproductionCapsule } from "../../storageInsights";

function exportCapsule(run: BenchRun) {
  saveFile(`mapio-run-${run.id}-capsule.json`, JSON.stringify(reproductionCapsule(run), null, 2), "application/json").catch((error: unknown) => console.error("Export failed", error));
}

function Card({ title, children }: { title: string; children: React.ReactNode }) {
  return <section className="dk-box" style={{ padding: "var(--sp-4)", marginBottom: "var(--sp-4)" }}><h3 style={{ marginTop: 0 }}>{title}</h3>{children}</section>;
}

export default function StorageInsightsView({ run, result, history }: { run: BenchRun; result: BenchResult; history: BenchRun[] }) {
  const findings = diagnoseRun(run);
  const fingerprint = driveFingerprint(run, history);
  const matches = profileFidelity(result);
  const drift = driftAssessment(run, result, history);

  return <div style={{ display: "grid", gap: "var(--sp-3)", padding: "var(--sp-4)", maxWidth: 1100 }}>
    <header style={{ display: "flex", justifyContent: "space-between", gap: "var(--sp-4)", alignItems: "center", flexWrap: "wrap" }}>
      <div><div className="dk-sub">Storage behavior, with evidence coverage</div><div className="small dim">Selected row: {result.name}. Hypotheses guide follow-up; they do not establish physical cause.</div></div>
      <button className="btn primary" type="button" onClick={() => exportCapsule(run)}>Export reproduction capsule</button>
    </header>

    <Card title="Evidence-led diagnosis">
      <div style={{ display: "grid", gap: "var(--sp-3)" }}>
        {findings.map((finding) => <article key={finding.id} style={{ borderLeft: `3px solid ${finding.level === "error" ? "var(--danger, #f87171)" : finding.level === "warn" ? "var(--warning, #fbbf24)" : "var(--accent, #7dd3fc)"}`, paddingLeft: "var(--sp-3)" }}>
          <strong>{finding.title}</strong>
          <ul className="small">{finding.evidence.map((item, index) => <li key={`e${index}`}>{item}</li>)}</ul>
          {finding.counterEvidence.length > 0 && <div className="small dim">Limits: {finding.counterEvidence.join(" ")}</div>}
          <div className="small">Next probe: {finding.nextProbe}</div>
        </article>)}
      </div>
    </Card>

    <Card title="Device behavior fingerprint">
      <div className="small dim">Coverage view across saved runs sharing the stable hashed device identity. It is not a composite performance score.</div>
      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(240px, 1fr))", gap: "var(--sp-3)", marginTop: "var(--sp-3)" }}>
        {fingerprint.map((dimension) => <article key={dimension.id} className="dk-box" style={{ padding: "var(--sp-3)" }}>
          <strong>{dimension.covered ? "●" : "○"} {dimension.label}</strong><div className="small dim">{dimension.evidence}</div>
        </article>)}
      </div>
    </Card>

    <Card title="Workload fidelity map">
      <p className="small dim">Similarity to registered built-in profile rows, across the dimensions MapIO can compare. This is not protocol certification or benchmark equivalence.</p>
      <div style={{ display: "grid", gap: "var(--sp-2)" }}>
        {matches.map((match) => <details key={match.id} className="cmp-chip">
          <summary><strong>{match.name}</strong> · {match.lane} · {Math.round(match.score * 100)}% of known dimensions matched</summary>
          <div className="small">Matched: {match.matched.join(", ") || "none"}</div>
          <div className="small">Different: {match.different.join(", ") || "none"}</div>
          <div className="small dim">Unknown: {match.unknown.join(", ") || "none"}</div>
          <div className="small dim">{match.summary}</div>
        </details>)}
      </div>
    </Card>

    <Card title="Personal baseline drift">
      <strong>{drift.status.replaceAll("_", " ").toUpperCase()}</strong>
      <p className="small">{drift.message}</p>
      <div className="small dim">Matched prior rows: {drift.sampleCount}{drift.baselineMedian != null ? ` · baseline median ${drift.baselineMedian.toLocaleString()} B/s` : ""}{drift.deltaPct != null ? ` · change ${drift.deltaPct.toFixed(1)}%` : ""}</div>
      <p className="small dim">Requires the same hashed device identity, model, bus, filesystem and workload shape. Minimum three prior runs; uses a median and MAD threshold to reduce single-run noise. Drift is a signal to investigate, not proof of degradation.</p>
    </Card>
  </div>;
}
