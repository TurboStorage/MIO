import type { BenchRun } from "../types";
type MField = { value: string | number | null; reason: string | null };
/** Flat rows; the schema-3 `state` group is expanded so its fields are visible like the rest (never rendered as one object). */
export function manifestEntries(m: Record<string, unknown>): [string, number | MField][] {
  const out: [string, number | MField][] = [];
  for (const [k, v] of Object.entries(m)) {
    if (k === "schema") continue;
    if (k === "state" && v && typeof v === "object") for (const [k2, v2] of Object.entries(v as Record<string, MField>)) out.push([k2, v2]);
    else out.push([k, v as number | MField]);
  }
  return out;
}
export default function RunManifest({ run }: { run: BenchRun | null }) {
  if (!run) return null;
  return <details className="dk-box run-manifest"><summary>Run conditions{run.manifest ? ` · schema ${run.manifest.schema}` : " · not recorded in this older run"}</summary>{run.manifest && <table><thead><tr><th>Condition</th><th>Recorded value</th></tr></thead><tbody>{manifestEntries(run.manifest).map(([key, field]) => <tr key={key}><td>{key.replaceAll("_", " ")}</td><td>{typeof field === "number" ? field : field.value != null ? String(field.value) : `Unavailable: ${field.reason || "not recorded"}`}</td></tr>)}</tbody></table>}</details>;
}
