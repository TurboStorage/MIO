import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { api } from "../api";
import type { TuningItem } from "../types";
import { assignLanes, laneCountFor } from "../tuningLanes";

/**
 * Tuning: a read-only check of system settings that change SSD results. Each row says what is set now,
 * why it matters, how to read it yourself and how to change it. MapIO never changes any of them.
 */

const LABEL: Record<TuningItem["status"], string> = { ok: "Good", note: "Worth knowing", warn: "Check this", info: "Info", unknown: "Unknown" };

export default function TuningView() {
  const [items, setItems] = useState<TuningItem[] | null>(null);
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState<string | null>(null);
  const [lanes, setLanes] = useState(3);
  const listRef = useRef<HTMLDivElement>(null);
  const mounted = useRef(true);
  const copyTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      clearTimeout(copyTimer.current);
    };
  }, []);

  useEffect(() => {
    const el = listRef.current;
    if (!el) return;
    const update = () => setLanes(laneCountFor(el.clientWidth));
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const copyCmd = useCallback((key: string, text: string) => {
    navigator.clipboard
      .writeText(text)
      .then(() => {
        if (!mounted.current) return;
        setCopied(key);
        clearTimeout(copyTimer.current);
        copyTimer.current = window.setTimeout(() => {
          if (mounted.current) setCopied((cur) => (cur === key ? null : cur));
        }, 1800);
      })
      .catch(() => {});
  }, []);

  const load = useCallback(() => {
    setBusy(true);
    setErr("");
    api
      .tuningReport()
      .then((r) => {
        if (mounted.current) setItems(r);
      })
      .catch((e) => {
        if (mounted.current) setErr(String(e));
      })
      .finally(() => {
        if (mounted.current) setBusy(false);
      });
  }, []);
  useEffect(load, [load]);

  const groupNames = items ? [...new Set(items.map((i) => i.group))] : [];
  const groupCards = groupNames.map((name) => ({ name, cards: items!.filter((i) => i.group === name).length }));
  const laneGroups = items ? assignLanes(groupCards, lanes) : [];
  const warn = items?.filter((i) => i.status === "warn").length ?? 0;
  const note = items?.filter((i) => i.status === "note").length ?? 0;

  const renderGroup = (g: string) => (
    <section key={g} className="tn-group">
      <h2>{g}</h2>
      {items!
        .filter((i) => i.group === g)
        .map((i) => {
          const readKey = `${i.id}:read`;
          const setKey = `${i.id}:set`;
          return (
            <article key={i.id} className={"tn-card " + i.status}>
              <header>
                <span className={"tn-chip " + i.status}>{LABEL[i.status]}</span>
                <b>{i.title}</b>
              </header>
              <pre className="tn-val mono">{i.value}</pre>
              <p>{i.why}</p>
              <details>
                <summary>How to read and change it</summary>
                <div className="tn-how">
                  <div className="dim">Read it yourself</div>
                  <div style={{ display: "flex", alignItems: "flex-start", gap: "var(--sp-2)" }}>
                    <code className="mono" style={{ flex: 1 }}>
                      {i.read}
                    </code>
                    <button
                      className="btn"
                      style={{ padding: "var(--sp-1) var(--sp-2)", fontSize: "var(--fs-xs)", flexShrink: 0 }}
                      onClick={() => copyCmd(readKey, i.read)}
                    >
                      {copied === readKey ? "Copied" : "Copy"}
                    </button>
                  </div>
                  {i.set && (
                    <>
                      <div className="dim">Change it</div>
                      <div style={{ display: "flex", alignItems: "flex-start", gap: "var(--sp-2)" }}>
                        <code className="mono" style={{ flex: 1 }}>
                          {i.set}
                        </code>
                        <button
                          className="btn"
                          style={{ padding: "var(--sp-1) var(--sp-2)", fontSize: "var(--fs-xs)", flexShrink: 0 }}
                          onClick={() => copyCmd(setKey, i.set!)}
                        >
                          {copied === setKey ? "Copied" : "Copy"}
                        </button>
                      </div>
                    </>
                  )}
                </div>
              </details>
            </article>
          );
        })}
    </section>
  );

  return (
    <div className="tn-view" role="region" aria-label="Tuning">
      <div className="tn-bar">
        <div>
          <b>System settings that change SSD results</b>
          <div className="dim tn-sub">
            Read-only. MapIO shows what is set; it never changes anything. {items ? `${warn} to check, ${note} worth knowing.` : ""}
          </div>
        </div>
        <button className="btn" onClick={load} disabled={busy}>
          {busy ? "Checking…" : "Check again"}
        </button>
      </div>
      <div className="tn-list" ref={listRef}>
        {err && <div className="br-err">{err}</div>}
        {!items && !err && <div className="dim">Reading settings…</div>}
        {items && !items.length && !err && <div className="dim">No tuning checks available on this system.</div>}
        {items && items.length > 0 && (
          <div className="tn-lanes" style={{ "--tn-lanes": Math.max(1, laneGroups.length) } as CSSProperties}>
            {laneGroups.map((names) => (
              <div className="tn-lane" key={names.join("|")}>
                {names.map(renderGroup)}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
