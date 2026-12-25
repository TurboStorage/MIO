import type { Gate, GateItem } from "../compareGate";
import "../compareGate.css";

/**
 * The comparison banner. A mismatch, an unverifiable pair or a failed check withholds the delta until the reader acknowledges it;
 * afterwards the banner stays, so the warning remains attached to the number. Every state is text, not color alone.
 */

function Lines({ items }: { items: GateItem[] }) {
  return (
    <ul className="cg-list">
      {items.map((i) => (
        <li key={i.field}>
          <b>{i.label}:</b> A {i.a} · B {i.b}
          {i.hint && <div className="cg-hint">{i.hint}</div>}
        </li>
      ))}
    </ul>
  );
}

export function CompareGateBanner({ gate, acknowledged, onAck, what = "delta" }: { gate: Gate; acknowledged: boolean; onAck: (v: boolean) => void; what?: string }) {
  if (gate.status === "same" || gate.status === "match") return null;
  if (gate.status === "pending") {
    return (
      <div className="cg cg-info" role="status">
        {gate.title}
      </div>
    );
  }
  const level = gate.status === "failed" ? "err" : gate.mustAcknowledge ? "warn" : "info";
  return (
    <div className={`cg cg-${level}`} role={gate.mustAcknowledge ? "alert" : "status"}>
      <div className="cg-title">
        <b>{gate.title}</b>
        {gate.summary && <span> · {gate.summary}</span>}
        {(gate.blocking.length > 0 || gate.unverified.length > 0) && (
          <span> · {gate.blocking.length} differing, {gate.unverified.length} unverified setting(s); latency percentiles are never averaged</span>
        )}
      </div>
      {gate.error && <div className="cg-sub">{gate.error}</div>}
      {gate.blocking.length > 0 && (
        <>
          <div className="cg-sub">These settings differ, so a speed difference may come from them and not from the drive:</div>
          <Lines items={gate.blocking} />
        </>
      )}
      {gate.unverified.length > 0 && (
        <>
          <div className="cg-sub">These settings were not recorded in one or both runs, so they cannot be compared:</div>
          <Lines items={gate.unverified} />
        </>
      )}
      {gate.context.length > 0 && (
        <details className="cg-sub">
          <summary>Other differences ({gate.context.length}): review the run context</summary>
          <Lines items={gate.context} />
        </details>
      )}
      {gate.mustAcknowledge &&
        (acknowledged ? (
          <div className="cg-actions">
            <span>The {what} below is shown with this warning attached (⚠).</span>
            <button type="button" className="btn" onClick={() => onAck(false)}>
              Hide the {what}
            </button>
          </div>
        ) : (
          <div className="cg-actions">
            <span>The {what} is withheld.</span>
            <button type="button" className="btn" onClick={() => onAck(true)}>
              Show the {what} anyway
            </button>
          </div>
        ))}
    </div>
  );
}
