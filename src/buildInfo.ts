declare const __APP_VERSION__: string | undefined;
declare const __SOURCE_TIME__: string | undefined;

/** "2026-12-25 16:05 UTC" from an ISO time; empty when it is unknown. */
export function buildLabel(iso: string | undefined): string {
  const time = iso ? new Date(iso) : null;
  return time && !Number.isNaN(time.getTime()) ? `${time.toISOString().slice(0, 16).replace("T", " ")} UTC` : "";
}
export const APP_VERSION = typeof __APP_VERSION__ === "string" ? __APP_VERSION__ : "";
export const APP_BUILD = buildLabel(typeof __SOURCE_TIME__ === "string" ? __SOURCE_TIME__ : undefined);
