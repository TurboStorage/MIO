import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { BUILTIN, type Profile } from "../benchProfile";
import { hasUnsavedEdits, methodChoices, methodHeadlineLabel, methodKindLabel, methodProfiles, methodSizeMb, profileFromMethodConfig } from "../methodPicker";
import type { MethodInfo } from "../types";
import "./MethodPicker.css";

let methodsCache: Promise<MethodInfo[]> | null = null;

/** The reviewer methods from the backend, fetched once. A failed fetch is not cached, so the next mount tries again. */
function loadMethods(): Promise<MethodInfo[]> {
  if (!methodsCache) {
    methodsCache = api.benchMethods().catch(() => {
      methodsCache = null;
      return [];
    });
  }
  return methodsCache;
}

/** The reviewer methods the editor can copy; empty until loaded (or when the backend lists none). */
export function useReviewerMethods(): MethodInfo[] {
  const [methods, setMethods] = useState<MethodInfo[]>([]);
  useEffect(() => {
    let live = true;
    loadMethods().then((m) => {
      if (live) setMethods(m);
    });
    return () => {
      live = false;
    };
  }, []);
  return methods;
}

/**
 * The bench editor's reviewer method picker. Choosing a method replaces the editor's tests and settings with the method's
 * config for this drive; if the profile has unsaved edits, a "Replace my settings?" prompt comes first.
 * Choosing MapIO's burst method only clears the method label and leaves the tests as they are.
 */
export default function MethodPicker({ profile, onChange, drive, disabled, saved }: { profile: Profile; onChange: (p: Profile) => void; drive: string; disabled: boolean; saved: Profile[] }) {
  const methods = useReviewerMethods();
  const [methodId, setMethodId] = useState<string>(profile.method ?? "");
  // The profile variant comes back from the saved profile, so a reload shows the variant that was applied.
  const [variant, setVariant] = useState<string>(profile.method_profile ?? "");
  const [pending, setPending] = useState<{ id: string; variant: string; next: Profile } | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  // The JSON of the profile as last applied from a method (or cleared to burst): the baseline for "unsaved edits".
  const applied = useRef<string | null>(null);

  useEffect(() => {
    setMethodId(profile.method ?? "");
    setVariant(profile.method_profile ?? "");
  }, [profile.method, profile.method_profile]);

  const info = methods.find((m) => m.id === methodId);
  const profiles = methodProfiles(methodId);

  const commit = (id: string, v: string, next: Profile) => {
    applied.current = JSON.stringify(next);
    setMethodId(id);
    setVariant(v);
    setPending(null);
    onChange(next);
  };

  const choose = async (id: string, v: string) => {
    setErr(null);
    setPending(null);
    if (!id) {
      const next: Profile = { ...profile, method: undefined };
      applied.current = JSON.stringify(next);
      setMethodId("");
      setVariant("");
      onChange(next);
      return;
    }
    setBusy(true);
    try {
      const cfg = await api.benchMethodConfig(id, drive, methodSizeMb(id, methods, profile.size_mb), v);
      const next = profileFromMethodConfig(cfg, id, v);
      if (hasUnsavedEdits(profile, [...BUILTIN, ...saved], applied.current)) setPending({ id, variant: v, next });
      else commit(id, v, next);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "The method could not be loaded.");
    } finally {
      setBusy(false);
    }
  };

  const pendingInfo = pending ? methods.find((m) => m.id === pending.id) : undefined;

  return (
    <div className="mp" aria-label="Reviewer method">
      <div className="mp-row">
        <label>
          Reviewer method
          <select value={methodId} disabled={disabled || busy} onChange={(e) => void choose(e.target.value, methodProfiles(e.target.value)[0] ?? "")}>
            {methodChoices(methods).map((c) => (
              <option key={c.value} value={c.value}>
                {c.label}
              </option>
            ))}
          </select>
        </label>
        {profiles.length > 0 && (
          <label>
            Profile
            <select value={variant || profiles[0]} disabled={disabled || busy} onChange={(e) => void choose(methodId, e.target.value)}>
              {profiles.map((v) => (
                <option key={v} value={v}>
                  {v}
                </option>
              ))}
            </select>
          </label>
        )}
        {busy && <span className="dim">Loading the method…</span>}
        {err && <span className="mp-err" role="status">{err}</span>}
      </div>
      {pending && (
        <div className="mp-confirm" role="alertdialog" aria-label="Replace my settings?">
          <span>
            <b>Replace my settings?</b> This profile has unsaved edits. {pendingInfo ? `${pendingInfo.tool} ${pendingInfo.tool_version}` : "The method"} will replace its tests and settings for {drive || "this drive"}.
          </span>
          <button className="btn" onClick={() => commit(pending.id, pending.variant, pending.next)}>
            Replace my settings
          </button>
          <button className="btn" onClick={() => setPending(null)}>
            Keep my settings
          </button>
        </div>
      )}
      {info && (
        <div className="mp-note">
          <div>
            <b>Copies:</b> {info.copies}
          </div>
          <div>
            <b>Differs:</b> {info.differs}
          </div>
          <div>
            <b>Statistic:</b> {info.statistic}
          </div>
          <div className="dim">{methodKindLabel(info.kind)}. {methodHeadlineLabel(info.headline_policy)}</div>
        </div>
      )}
    </div>
  );
}
