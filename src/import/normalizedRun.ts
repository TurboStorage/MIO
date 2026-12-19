import { isSafePublicationUrl, type ComparisonContext, type ImportedRow, type ImportedRun, type PublicationReference } from "../charts/contracts";

const MAX_CHARS = 10 * 1024 * 1024;
const MAX_ROWS = 10_000;
const MAX_TEXT = 2_000;
const MAX_CONTEXT_NUMBER = 1_000_000_000_000;
const finite = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const text = (v: unknown, field: string, file: string, optional = false): string | undefined => {
  if (optional && v == null) return undefined;
  if (typeof v !== "string" || !v.trim() || v.length > MAX_TEXT) throw new Error(`${file}: ${field} must be a non-empty string of at most ${MAX_TEXT} characters`);
  return v;
};
const contextFields = ["workload", "metric", "unit", "timing_basis", "target", "cache_state", "platform", "link"] as const;
const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);
const boundedTextArray = (v: unknown, field: string, file: string, maxItems = 1_000): string[] => {
  if (!Array.isArray(v) || v.length > maxItems || v.some((item) => typeof item !== "string" || !item.trim() || item.length > MAX_TEXT))
    throw new Error(`${file}: ${field} must be an array of at most ${maxItems} bounded non-empty strings`);
  return v as string[];
}

function parseMetric(v: unknown, row: number, file: string): NonNullable<ImportedRow["metric"]> | undefined {
  if (v == null) return undefined;
  if (!record(v)) throw new Error(`${file}: row ${row}.metric must be an object`);
  const key = text(v.key, `row ${row}.metric.key`, file)!;
  const unit = text(v.unit, `row ${row}.metric.unit`, file)!;
  const status = v.status;
  if (!["drive_limited", "informational", "unverified", "failed"].includes(String(status))) throw new Error(`${file}: row ${row}.metric.status is invalid`);
  if (v.value != null && (!finite(v.value) || v.value < 0)) throw new Error(`${file}: row ${row}.metric.value must be a non-negative finite number`);
  if (status !== "failed" && !finite(v.value)) throw new Error(`${file}: row ${row}.metric.value is required unless the metric failed`);
  const evidence = text(v.evidence, `row ${row}.metric.evidence`, file, true);
  const scope = v.scope;
  if (scope != null && scope !== "single_rig" && scope !== "confirmed_across_drives") throw new Error(`${file}: row ${row}.metric.scope is invalid`);
  if (status === "drive_limited" && (!evidence || !scope)) throw new Error(`${file}: row ${row}.metric marked drive_limited needs bottleneck evidence and scope`);
  const failures = v.failures == null ? undefined : boundedTextArray(v.failures, `row ${row}.metric.failures`, file);
  if (status === "failed" && (!failures?.length || v.value != null)) throw new Error(`${file}: row ${row}.metric failed status needs failure evidence and cannot include a value`);
  const repeats = v.repeats;
  if (repeats != null && (!Array.isArray(repeats) || repeats.length > 1_000 || repeats.some((item) => !finite(item) || item < 0)))
    throw new Error(`${file}: row ${row}.metric.repeats must contain at most 1000 non-negative finite numbers`);
  return { key, unit, status: status as NonNullable<ImportedRow["metric"]>["status"], ...(finite(v.value) ? { value: v.value } : {}), ...(evidence ? { evidence } : {}), ...(scope ? { scope } : {}), ...(failures ? { failures } : {}), ...(repeats ? { repeats: repeats as number[] } : {}) };
}

/** Interchange format for structured external measurements and publication reference points. */
export function parseNormalizedRun(textIn: string, fileName: string): ImportedRun {
  if (textIn.length > MAX_CHARS) throw new Error(`${fileName}: normalized run exceeds the ${MAX_CHARS} character limit`);
  let raw: unknown;
  try { raw = JSON.parse(textIn); } catch { throw new Error(`${fileName}: expected normalized run JSON`); }
  if (!record(raw)) throw new Error(`${fileName}: expected an object`);
  const d = raw as Record<string, unknown>;
  if (d.mapio_schema !== "normalized-run" || d.schema_version !== 1) throw new Error(`${fileName}: unsupported normalized run schema; expected mapio_schema normalized-run, schema_version 1`);
  const toolVersion = text(d.tool_version, "tool_version", fileName)!;
  const label = text(d.label, "label", fileName)!;
  if (d.when_ms != null && (!finite(d.when_ms) || d.when_ms < 0)) throw new Error(`${fileName}: when_ms must be a non-negative finite number`);
  if (!Array.isArray(d.rows) || d.rows.length < 1 || d.rows.length > MAX_ROWS) throw new Error(`${fileName}: rows must contain 1 to ${MAX_ROWS} entries`);
  let publication: ImportedRun["publication"];
  if (d.publication != null) {
    if (!record(d.publication) || !isSafePublicationUrl(d.publication.url)) throw new Error(`${fileName}: publication must include a safe HTTPS URL without embedded credentials`);
    const p = d.publication as Record<string, unknown>;
    const points: NonNullable<PublicationReference["points"]> = [];
    if (p.points != null) {
      if (!Array.isArray(p.points) || p.points.length > 1_000) throw new Error(`${fileName}: publication.points must contain at most 1000 reference points`);
      for (let i = 0; i < p.points.length; i++) {
        const value = p.points[i];
        if (!record(value)) throw new Error(`${fileName}: publication point ${i + 1} must be an object`);
        const name = text(value.name, `publication point ${i + 1}.name`, fileName)!;
        const key = text(value.key, `publication point ${i + 1}.key`, fileName)!;
        const unit = text(value.unit, `publication point ${i + 1}.unit`, fileName)!;
        if (!finite(value.value)) throw new Error(`${fileName}: publication point ${i + 1}.value must be finite`);
        const locator = text(value.locator, `publication point ${i + 1}.locator`, fileName, true);
        let pointContext: ComparisonContext | undefined;
        if (value.comparison != null) {
          if (!record(value.comparison)) throw new Error(`${fileName}: publication point ${i + 1}.comparison must be an object`);
          const referenceContext = value.comparison;
          pointContext = Object.fromEntries(contextFields.flatMap((field) => {
            const fieldValue = text(referenceContext[field], `publication point ${i + 1}.comparison.${field}`, fileName, true);
            return fieldValue ? [[field, fieldValue]] : [];
          })) as ComparisonContext;
          const window = referenceContext.window_s, offered = referenceContext.offered_iops;
          if (window != null && (!finite(window) || window <= 0 || window > 31_536_000)) throw new Error(`${fileName}: publication point ${i + 1}.comparison.window_s must be positive and at most one year`);
          if (offered != null && (!finite(offered) || offered <= 0 || offered > MAX_CONTEXT_NUMBER)) throw new Error(`${fileName}: publication point ${i + 1}.comparison.offered_iops must be positive and bounded`);
          if (window != null) pointContext.window_s = window as number;
          if (offered != null) pointContext.offered_iops = offered as number;
        }
        points.push({ name, key, value: value.value, unit, ...(locator ? { locator } : {}), ...(pointContext ? { comparison: pointContext } : {}) });
      }
    }
    const locator = text(p.locator, "publication.locator", fileName, true);
    const publicationName = text(p.publication, "publication.publication", fileName, true);
    publication = { url: p.url as string, ...(locator ? { locator } : {}), ...(publicationName ? { publication: publicationName } : {}), ...(p.points != null ? { points } : {}) };
  }
  const rows: ImportedRow[] = d.rows.map((value, i) => {
    if (!value || typeof value !== "object") throw new Error(`${fileName}: row ${i + 1} must be an object`);
    const r = value as Record<string, unknown>;
    const name = text(r.name, `row ${i + 1}.name`, fileName)!;
    for (const key of ["bs", "qd", "threads", "read_pct", "iops", "mbps", "ios"] as const) if (!finite(r[key]) || r[key] < 0) throw new Error(`${fileName}: row ${i + 1}.${key} must be a non-negative finite number`);
    const bs = r.bs as number, qd = r.qd as number, threads = r.threads as number, readPct = r.read_pct as number, iops = r.iops as number, mbps = r.mbps as number, ios = r.ios as number;
    if (readPct > 100 || !Number.isInteger(readPct) || bs <= 0 || qd <= 0 || threads <= 0 || !Number.isInteger(bs) || !Number.isInteger(qd) || !Number.isInteger(threads) || !Number.isInteger(ios)) throw new Error(`${fileName}: row ${i + 1} has invalid block size, queue, thread, read-percent, or I/O count`);
    if (typeof r.seq !== "boolean") throw new Error(`${fileName}: row ${i + 1}.seq must be boolean`);
    const comparison = r.comparison == null ? undefined : r.comparison;
    if (comparison != null && !record(comparison)) throw new Error(`${fileName}: row ${i + 1}.comparison must be an object`);
    const comparisonRecord = record(comparison) ? comparison : undefined;
    const normalizedComparison: ComparisonContext | undefined = comparisonRecord ? Object.fromEntries(contextFields.flatMap((key) => {
      const value = text(comparisonRecord[key], `row ${i + 1}.comparison.${key}`, fileName, true);
      return value ? [[key, value]] : [];
    })) as ComparisonContext : undefined;
    if (comparisonRecord?.window_s != null && (!finite(comparisonRecord.window_s) || comparisonRecord.window_s <= 0 || comparisonRecord.window_s > MAX_CONTEXT_NUMBER)) throw new Error(`${fileName}: row ${i + 1}.comparison.window_s must be positive and bounded`);
    if (comparisonRecord?.offered_iops != null && (!finite(comparisonRecord.offered_iops) || comparisonRecord.offered_iops <= 0 || comparisonRecord.offered_iops > MAX_CONTEXT_NUMBER)) throw new Error(`${fileName}: row ${i + 1}.comparison.offered_iops must be positive and bounded`);
    if (normalizedComparison && comparisonRecord?.window_s != null) normalizedComparison.window_s = comparisonRecord.window_s as number;
    if (normalizedComparison && comparisonRecord?.offered_iops != null) normalizedComparison.offered_iops = comparisonRecord.offered_iops as number;
    const metric = parseMetric(r.metric, i + 1, fileName);
    for (const key of ["p50_us", "p99_us", "p999_us"] as const) if (r[key] != null && (!finite(r[key]) || r[key] < 0)) throw new Error(`${fileName}: row ${i + 1}.${key} must be a non-negative finite number`);
    return { name, bs, qd, threads, read_pct: readPct, seq: r.seq, iops, mbps, hist: [], ios,
      ...(finite(r.p50_us) && r.p50_us >= 0 ? { p50_us: r.p50_us } : {}), ...(finite(r.p99_us) && r.p99_us >= 0 ? { p99_us: r.p99_us } : {}), ...(finite(r.p999_us) && r.p999_us >= 0 ? { p999_us: r.p999_us } : {}),
      ...(metric ? { metric } : {}), ...(normalizedComparison ? { comparison: normalizedComparison } : {}) };
  });
  const notes = d.notes == null ? [] : boundedTextArray(d.notes, "notes", fileName, MAX_ROWS);
  return { tool: "normalized-run", version: toolVersion, source_file: fileName, speed_unit: "bytes_per_second", label, ...(finite(d.when_ms) ? { when_ms: d.when_ms } : {}), rows, notes: [...notes, "Versioned normalized external evidence. Original JSON is retained; comparison eligibility is decided from each row's structured context."], ...(publication ? { publication } : {}), evidence: { schema_version: 1, original_json: textIn } };
}
