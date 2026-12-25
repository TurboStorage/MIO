import { hasResult } from "../benchValidity";
import { headline, passBreakdown, trustFlags, type TrustInput, type TrustLevel } from "../resultTrust";
import "../resultTrust.css";

/**
 * The trust block of one benchmark result: median and pass-to-pass spread first, then the flags (unstable run, requested vs
 * achieved I/O load, missing telemetry, steady state), each with a short explanation. All text comes from resultTrust.ts.
 * Color is never the only cue: every flag is a word, and warnings carry their explanation inline.
 */

const BADGE: Record<TrustLevel, string> = { err: "err", warn: "warn", info: "info", ok: "info" };

export function ResultTrust({ r, spd }: { r: TrustInput; spd: (bps: number) => string }) {
  const h = headline(r), measured = hasResult(r.flags);
  const bd = passBreakdown(r);
  const flags = trustFlags(r);
  const shown = flags.filter((f) => f.level !== "ok");
  const quiet = flags.filter((f) => f.level === "ok");
  return (
    <div className="rt-box" role="note" aria-label="How far to trust this result">
      {!measured ? <div className="rt-head"><b>No result</b></div> : h.basis !== "single" && h.median != null ? (
        <div className="rt-head">
          <b>{bd.representativeLabel} {spd(bd.representative ?? h.median)}</b>
          {h.spreadPct != null && bd.worst != null && bd.best != null && (
            <span>
              {" "}
              · median {spd(h.median)} · best {spd(bd.best)} · worst {spd(bd.worst)} · spread {h.spreadPct.toFixed(1)}% ({h.passes} passes)
            </span>
          )}
          {h.basis === "fastest" && <span className="dim"> · the speed column is the fastest pass</span>}
        </div>
      ) : (
        <div className="rt-head dim">{h.passes === 1 ? "one pass: no median or spread" : "median and spread not recorded"}</div>
      )}
      {measured && bd.passes.length > 0 && (
        <div className="rt-passes" aria-label="Individual pass rates">
          {bd.passes.map((p) => (
            <span key={p.pass} className="rt-pass-chip">
              {p.label}: {spd(p.bps)}{p.isBest && bd.passes.length > 1 ? " (best)" : p.isWorst && bd.passes.length > 1 ? " (worst)" : ""}
            </span>
          ))}
        </div>
      )}
      {measured && bd.outlierDetected && (
        <div className="rt-flag">
          <span className="badge warn">outlier</span>
          <span className="rt-why">At least one pass deviates more than 15% from the median; compare individual passes.</span>
        </div>
      )}
      {shown.length > 0 && (
        <div className="rt-flags">
          {shown.map((f) => (
            <div key={f.id} className="rt-flag">
              <span className={"badge " + BADGE[f.level]} title={f.text}>
                {f.short}
              </span>
              {f.level === "warn" || f.level === "err" ? <span className="rt-why">{f.text}</span> : null}
            </div>
          ))}
        </div>
      )}
      {quiet.map((f) => (
        <div key={f.id} className="rt-ok dim" title={f.text}>
          {f.text}
        </div>
      ))}
    </div>
  );
}
