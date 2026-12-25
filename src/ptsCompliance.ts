import type { Profile } from "./benchProfile";
import type { PtsPlan, PtsReport } from "./types";
import { PTS_BENCHMARKS } from "./benchmarks/pts-standard";

export const reportFields = {
  test_date: "Test date", report_date: "Report date", operator: "Test operator", auditor: "Auditor (if applicable)",
  system: "System manufacturer and model", board: "Motherboard and model", cpu: "CPU", dram: "DRAM",
  adapter: "Host bus adapter", interposer: "Interposer", storage: "Primary storage", peripherals: "Peripherals",
  os: "Operating system and version", filesystem: "File system and version", software: "Test software and version",
  manufacturer: "Device manufacturer", interface: "Interface and speed", form_factor: "Form factor", media: "Media type",
};
export function missingFields(fields: PtsPlan["report_fields"]) {
  return Object.keys(reportFields).filter(key => key !== "auditor" && !fields?.[key]?.trim());
}

export function standardProfile(plan: PtsPlan, strict: boolean): Profile {
  const template = PTS_BENCHMARKS.find(p => p.pts?.test === plan.test && p.pts.class === (plan.class ?? "enterprise"));
  if (!template) throw Error("Unknown PTS procedure");
  return { ...structuredClone(template), pts: { ...template.pts!, strict, report_fields: plan.report_fields } };
}

export function evidenceGaps(r: PtsReport) {
  const issues = [...r.deviations];
  if (r.not_run.length) issues.push("Omitted workload cells");
  if (!r.purge?.model || !r.purge.identify_serial || !r.purge.firmware) issues.push("Device identification or purge evidence");
  if (!r.user_capacity_bytes || !r.target_bytes) issues.push("Capacity evidence");
  if (r.write_cache_enabled == null || !r.unbuffered) issues.push("Cache settings");
  if (r.wsat_minutes.length && r.wsat_minute_bytes?.length !== r.wsat_minutes.length) issues.push("WSAT cumulative byte series");
  if (missingFields(r.report_fields).length) issues.push("Incomplete section 5 report fields");
  return issues;
}
