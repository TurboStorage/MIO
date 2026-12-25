import { diskName } from "../hostOs";
import type { ProbeSnapshot } from "../probe";
import type { ReviewerWorkflowAttempt } from "./reviewer-attempt-store";

export interface ReviewerTargetIdentity {
  identity: string;
  serial: string;
  model: string | null;
  namespace: string | null;
  source: "identify.serial" | "windows_serial" | "raw.serial";
  locator?: string;
}

export type ReviewerTargetIdentityResult =
  | { identity: ReviewerTargetIdentity; reason: null }
  | { identity: null; reason: string };

const canonical = (value: string) => value.trim().replace(/\s+/g, " ").toLocaleLowerCase("en-US");

/** A normal volume is eligible only when the read-only probe reports a device serial. */
export function reviewerVolumeIdentity(target: string, snapshot: ProbeSnapshot | null | undefined): ReviewerTargetIdentityResult {
  const identifySerial = snapshot?.identify?.serial?.trim();
  const windowsSerial = snapshot?.windows_serial?.trim();
  const serial = identifySerial || windowsSerial;
  if (!target.trim()) return { identity: null, reason: "Select a target volume before starting a reviewer workflow." };
  if (!serial || ["unknown", "not reported", "not recorded", "none"].includes(canonical(serial))) return { identity: null, reason: `The read-only probe for ${target} did not report an NVMe Identify serial or Windows storage serial. Reviewer starts and resume are blocked until a stable device identity is available.` };

  const model = snapshot?.identify?.model?.trim() || null;
  const namespace = snapshot?.namespace_name?.trim() || (snapshot?.namespace_id != null ? `id:${snapshot.namespace_id}` : null);
  const parts = [
    `volume:${canonical(target)}`,
    `serial:${canonical(serial)}`,
    `model:${model ? canonical(model) : "unknown"}`,
    `namespace:${namespace ? canonical(namespace) : "unknown"}`,
  ];
  return {
    identity: { identity: parts.join("|"), serial, model, namespace, source: identifySerial ? "identify.serial" : "windows_serial" },
    reason: null,
  };
}

/** Raw-device identity remains tied to the explicit raw-disk serial confirmation. */
export function reviewerRawTargetIdentity(diskNumber: number, model: string, serialValue: string): ReviewerTargetIdentityResult {
  const serial = serialValue.trim();
  if (!serial || ["unknown", "not reported", "not recorded", "none"].includes(canonical(serial))) return { identity: null, reason: `${diskName(diskNumber)} did not report a serial. Reviewer starts and resume are blocked until the raw target has a stable serial.` };
  const normalizedModel = model.trim() || null;
  return {
    identity: {
      identity: `raw|serial:${canonical(serial)}|model:${normalizedModel ? canonical(normalizedModel) : "unknown"}|namespace:unknown`,
      serial,
      model: normalizedModel,
      namespace: null,
      source: "raw.serial",
      locator: diskName(diskNumber),
    },
    reason: null,
  };
}

/** Changed preparation evidence starts a new durable attempt, preserving all old downstream stage results untouched. */
export function requiresNewReviewerAttempt(attempt: ReviewerWorkflowAttempt | null | undefined, targetIdentity: string, evidenceKey: string, evidenceValue: string): boolean {
  if (!attempt || attempt.targetIdentity !== targetIdentity) return true;
  const evidenceStageValue = [...attempt.stageAttempts].reverse().find((stage) => {
    const result = stage.result as { kind?: unknown; key?: unknown; value?: unknown } | undefined;
    return result?.kind === "operator_evidence" && result.key === evidenceKey && typeof result.value === "string";
  })?.result as { value: string } | undefined;
  const hasAttemptValue = Object.prototype.hasOwnProperty.call(attempt.evidence, evidenceKey);
  const existing = hasAttemptValue ? attempt.evidence[evidenceKey] : evidenceStageValue?.value;
  return existing !== undefined && existing !== evidenceValue;
}
