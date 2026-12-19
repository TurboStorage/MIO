import { isSafePublicationUrl, type ImportedRow, type ImportedRun, type PublicationReference } from "../charts/contracts";

type AiStatus = "drive_limited" | "informational" | "unverified" | "failed";
type AiEvidenceScope = "single_rig" | "confirmed_across_drives";
type AiMetric = {
  name: string;
  key: string;
  value?: number;
  unit: string;
  status: AiStatus;
  evidence?: string;
  scope?: AiEvidenceScope;
  failures?: string[];
  repeats?: number[];
  workload: string;
  target?: string;
  cache_state?: string;
  timing_basis?: string;
  window_s?: number;
  offered_iops?: number;
};

/** Versioned interchange format for AI suite results. This is separate from the suite's unverified CSV. */
export interface AiSuiteExportV1 {
  schema_version: 1;
  suite: string;
  suite_version: string;
  source_file?: string;
  when_ms?: number;
  platform?: string;
  link?: string;
  publication?: PublicationReference;
  validity?: string[];
  metrics: AiMetric[];
}

export const MAX_AI_EXPORT_CHARS = 10 * 1024 * 1024;
const MAX_METRICS = 10_000;
const MAX_REPEATS = 1_000;
const MAX_TEXT_FIELD = 2_000;
const MAX_CONTEXT_NUMBER = 1_000_000_000_000;

const finite = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const validStatus = (v: unknown): v is AiStatus => v === "drive_limited" || v === "informational" || v === "unverified" || v === "failed";
const validScope = (v: unknown): v is AiEvidenceScope => v === "single_rig" || v === "confirmed_across_drives";
const optionalText = (v: unknown, field: string, fileName: string, max = MAX_TEXT_FIELD): string | undefined => {
  if (v == null) return undefined;
  if (typeof v !== "string" || !v.trim() || v.length > max) throw new Error(`${fileName}: ${field} must be a non-empty string of at most ${max} characters`);
  return v;
}
const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);
const textArray = (v: unknown, field: string, fileName: string, maxItems: number): string[] => {
  if (!Array.isArray(v) || v.length > maxItems || v.some((x) => typeof x !== "string" || !x.trim() || x.length > MAX_TEXT_FIELD))
    throw new Error(`${fileName}: ${field} must be an array of at most ${maxItems} bounded non-empty strings`);
  return v as string[];
}

export function parseAiSuiteExport(text: string, fileName: string): ImportedRun {
  if (typeof text !== "string" || text.length > MAX_AI_EXPORT_CHARS) throw new Error(`${fileName}: AI export exceeds the ${MAX_AI_EXPORT_CHARS} character limit`);
  let data: unknown;
  try { data = JSON.parse(text); } catch { throw new Error(`${fileName}: expected normalized AI suite JSON`); }
  if (!record(data)) throw new Error(`${fileName}: expected an object`);
  const d = data as Partial<AiSuiteExportV1>;
  if (d.schema_version !== 1) throw new Error(`${fileName}: unsupported AI export schema_version, expected 1`);
  if (typeof d.suite !== "string" || !d.suite.trim() || d.suite.length > MAX_TEXT_FIELD || typeof d.suite_version !== "string" || !d.suite_version.trim() || d.suite_version.length > MAX_TEXT_FIELD) {
    throw new Error(`${fileName}: suite and suite_version are required`);
  }
  optionalText(d.source_file, "source_file", fileName);
  optionalText(d.platform, "platform", fileName);
  optionalText(d.link, "link", fileName);
  if (d.when_ms != null && (!finite(d.when_ms) || d.when_ms < 0)) throw new Error(`${fileName}: when_ms must be a non-negative finite number`);
  const validity = d.validity == null ? [] : textArray(d.validity, "validity", fileName, MAX_METRICS);
  if (!Array.isArray(d.metrics) || d.metrics.length === 0 || d.metrics.length > MAX_METRICS) throw new Error(`${fileName}: metrics must contain 1 to ${MAX_METRICS} entries`);
  const rows: ImportedRow[] = d.metrics.map((entry, i) => {
    if (!record(entry)) throw new Error(`${fileName}: metric ${i + 1} must be an object`);
    const m = entry as AiMetric;
    if (!m || typeof m !== "object" || typeof m.name !== "string" || !m.name.trim() || m.name.length > MAX_TEXT_FIELD || typeof m.key !== "string" || !m.key.trim() || m.key.length > MAX_TEXT_FIELD || typeof m.workload !== "string" || !m.workload.trim() || m.workload.length > MAX_TEXT_FIELD ||
      (m.status !== "failed" && !finite(m.value)) || (m.value != null && (!finite(m.value) || m.value < 0)) || typeof m.unit !== "string" || !m.unit.trim() || m.unit.length > MAX_TEXT_FIELD || !validStatus(m.status)) {
      throw new Error(`${fileName}: metric ${i + 1} needs name, key, workload, finite value, unit, and valid status`);
    }
    const evidence = optionalText(m.evidence, `metric ${i + 1} evidence`, fileName);
    if (m.scope != null && !validScope(m.scope)) throw new Error(`${fileName}: metric ${i + 1} scope must be single_rig or confirmed_across_drives`);
    const failures = m.failures == null ? undefined : textArray(m.failures, `metric ${i + 1} failures`, fileName, 1_000);
    if (m.status === "failed" && (!failures?.length || m.value != null)) throw new Error(`${fileName}: metric ${i + 1} failed status needs failure evidence and cannot include a value`);
    if (m.status === "drive_limited" && (!evidence || !validScope(m.scope))) {
      throw new Error(`${fileName}: metric ${i + 1} marked drive_limited needs bottleneck evidence and scope`);
    }
    if (m.repeats != null && (!Array.isArray(m.repeats) || m.repeats.length > MAX_REPEATS || m.repeats.some((v) => !finite(v) || v < 0))) throw new Error(`${fileName}: metric ${i + 1} repeats must be at most ${MAX_REPEATS} non-negative finite numbers`);
    optionalText(m.target, `metric ${i + 1} target`, fileName);
    optionalText(m.cache_state, `metric ${i + 1} cache_state`, fileName);
    optionalText(m.timing_basis, `metric ${i + 1} timing_basis`, fileName);
    if (m.window_s != null && (!finite(m.window_s) || m.window_s <= 0 || m.window_s > 31_536_000)) throw new Error(`${fileName}: metric ${i + 1} window_s must be between 0 and one year`);
    if (m.offered_iops != null && (!finite(m.offered_iops) || m.offered_iops <= 0 || m.offered_iops > MAX_CONTEXT_NUMBER)) throw new Error(`${fileName}: metric ${i + 1} offered_iops must be positive and bounded`);
    return {
      name: m.name,
      bs: 0, qd: 0, threads: 0, read_pct: 0, seq: false, iops: 0, mbps: 0, hist: [], ios: 0,
      metric: { key: m.key, value: m.value, unit: m.unit, status: m.status, ...(evidence ? { evidence } : {}), ...(m.scope ? { scope: m.scope } : {}), ...(failures ? { failures } : {}), ...(m.repeats ? { repeats: m.repeats } : {}) },
      comparison: { workload: m.workload, metric: m.key, unit: m.unit, ...(m.timing_basis ? { timing_basis: m.timing_basis } : {}), ...(finite(m.window_s) ? { window_s: m.window_s } : {}), ...(m.target ? { target: m.target } : {}), ...(m.cache_state ? { cache_state: m.cache_state } : {}), ...(d.platform ? { platform: d.platform } : {}), ...(d.link ? { link: d.link } : {}), ...(finite(m.offered_iops) ? { offered_iops: m.offered_iops } : {}) },
    };
  });
  if (d.publication != null) {
    if (!record(d.publication) || !isSafePublicationUrl(d.publication.url)) throw new Error(`${fileName}: publication must include a safe HTTPS URL without embedded credentials`);
    optionalText(d.publication.locator, "publication.locator", fileName);
    optionalText(d.publication.publication, "publication.publication", fileName);
    if (d.publication.points != null) {
      if (!Array.isArray(d.publication.points) || d.publication.points.length > 1_000) throw new Error(`${fileName}: publication.points must contain at most 1000 reference points`);
      for (let i = 0; i < d.publication.points.length; i++) {
        const point = d.publication.points[i] as unknown;
        if (!record(point) || typeof point.name !== "string" || !point.name.trim() || point.name.length > MAX_TEXT_FIELD || typeof point.key !== "string" || !point.key.trim() || point.key.length > MAX_TEXT_FIELD || !finite(point.value) || typeof point.unit !== "string" || !point.unit.trim() || point.unit.length > MAX_TEXT_FIELD) {
          throw new Error(`${fileName}: publication point ${i + 1} needs a bounded name, metric key, finite value, and unit`);
        }
        optionalText(point.locator, `publication point ${i + 1} locator`, fileName);
        if (point.comparison != null) {
          if (!record(point.comparison)) throw new Error(`${fileName}: publication point ${i + 1} comparison must be an object`);
          for (const key of ["workload", "metric", "unit", "timing_basis", "target", "cache_state", "platform", "link"] as const) optionalText(point.comparison[key], `publication point ${i + 1} comparison.${key}`, fileName);
          if (point.comparison.window_s != null && (!finite(point.comparison.window_s) || point.comparison.window_s <= 0 || point.comparison.window_s > 31_536_000)) throw new Error(`${fileName}: publication point ${i + 1} comparison.window_s must be positive and at most one year`);
          if (point.comparison.offered_iops != null && (!finite(point.comparison.offered_iops) || point.comparison.offered_iops <= 0 || point.comparison.offered_iops > MAX_CONTEXT_NUMBER)) throw new Error(`${fileName}: publication point ${i + 1} comparison.offered_iops must be positive and bounded`);
        }
      }
    }
  }
  return {
    tool: "ai-benchmark-suite", speed_unit: "bytes_per_second", version: `${d.suite} ${d.suite_version}`, source_file: d.source_file ?? fileName,
    label: `${d.suite} ${d.suite_version} · ${fileName}`, ...(finite(d.when_ms) ? { when_ms: d.when_ms } : {}), rows,
    notes: ["Normalized AI suite export v1. Metric values are ranked only when drive-limited and comparison conditions match."],
    comparison: { ...(d.platform ? { platform: d.platform } : {}), ...(d.link ? { link: d.link } : {}) },
    ...(d.publication ? { publication: d.publication } : {}),
    evidence: { schema_version: 1, original_json: text, validity },
  };
}
