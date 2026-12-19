/** Views that remain usable without the Linux activity collector. */
const LIMITED_VIEWS = new Set(["files", "memory", "gpu", "disks", "live_drives", "tuning", "bench", "analysis"]);

export function isLimitedLinux(error: string | null | undefined, accepted: boolean): boolean {
  return accepted && error === "linux_collector_unavailable";
}

export function limitedViewAvailable(view: string): boolean { return LIMITED_VIEWS.has(view); }
