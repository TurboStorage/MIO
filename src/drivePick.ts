/** Normalize Windows drive letters or absolute Linux mount points. */
export function normDrive(d: string | null | undefined): string {
  const value = (d ?? "").trim();
  if (value.startsWith("/")) return value.replace(/\/+$/, "") || "/";
  const m = value.match(/^([A-Za-z]):?\\?$/);
  return m ? `${m[1].toUpperCase()}:` : "";
}

/** Components below a selected folder, or an empty list for paths outside it. */
export function activePathParts(path: string, focus: string): string[] {
  const linux = path.startsWith("/");
  const sep = linux ? "/" : "\\";
  if (focus) {
    if (linux !== focus.startsWith("/")) return [];
    const base = focus === "/" ? "/" : focus.replace(linux ? /\/+$/ : /\\+$/, "");
    const prefix = base.endsWith(sep) ? base : base + sep;
    const matches = linux ? path.startsWith(prefix) : path.toLowerCase().startsWith(prefix.toLowerCase());
    if (!matches) return [];
    return path.slice(prefix.length).split(sep).filter(Boolean);
  }
  return path.split(sep).filter(Boolean);
}

export function joinActivePath(base: string, component: string): string {
  const sep = base.startsWith("/") ? "/" : "\\";
  return base ? `${base}${base.endsWith(sep) ? "" : sep}${component}` : component;
}

/** True for the folder itself and descendants, respecting platform case and component boundaries. */
export function pathContains(folder: string, path: string): boolean {
  if (!folder) return true;
  const linux = folder.startsWith("/");
  if (linux !== path.startsWith("/")) return false;
  const sep = linux ? "/" : "\\";
  const base = folder === "/" ? folder : folder.replace(linux ? /\/+$/ : /\\+$/, "");
  const left = linux ? path : path.toLowerCase();
  const right = linux ? base : base.toLowerCase();
  return left === right || left.startsWith(right.endsWith(sep) ? right : right + sep);
}

export function pathCrumbs(path: string): { label: string; path: string }[] {
  const linux = path.startsWith("/");
  const out = linux ? [{ label: "/", path: "/" }] : [];
  let current = linux ? "/" : "";
  for (const part of path.split(linux ? "/" : "\\").filter(Boolean)) {
    current = joinActivePath(current, part);
    out.push({ label: part, path: current });
  }
  return out;
}

export function containingDrive(path: string, drives: { d: string }[]): string {
  return drives.map((x) => normDrive(x.d)).filter((d) => d && pathContains(d, path))
    .sort((a, b) => b.length - a.length)[0] || "ALL";
}

/** A remembered drive choice, kept only when that drive exists now; otherwise "ALL" (unfiltered). */
export function validDrive(saved: string | null | undefined, drives: { d: string }[]): string {
  const d = normDrive(saved);
  return d && drives.some((x) => normDrive(x.d) === d) ? d : "ALL";
}

/** True when `path` lies on `drive` ("ALL" matches everything). */
export function onDrive(path: string, drive: string): boolean {
  if (!drive || drive === "ALL") return true;
  const d = normDrive(drive);
  if (d.startsWith("/")) return d === "/" ? path.startsWith("/") : path === d || path.startsWith(`${d}/`);
  return !!d && pathContains(d, path);
}

/** Why a workload capture of `drive` cannot start (no physical disk carries that letter), or null when it can. */
export function captureRefusal(drive: string, disks: { letters: string[] }[]): string | null {
  if (drive === "ALL") return disks.length ? null : "No physical drive is being measured yet; wait a moment and try again.";
  const d = normDrive(drive);
  if (!d) return "Pick a drive in the drive strip first.";
  return disks.some((x) => x.letters.some((l) => normDrive(l) === d))
    ? null
    : `${d} is not on a physical drive MapIO measures (a virtual, network or RAM drive has no disk counters). Pick another drive or All physical drives.`;
}

/** Ignores out-of-order replies: `begin()` numbers a request, `accept(n)` is true only for the newest answered one. */
export function latestOnly(): { begin(): number; accept(n: number): boolean } {
  let issued = 0;
  let applied = 0;
  return {
    begin: () => ++issued,
    accept: (n: number) => {
      if (n <= applied) return false;
      applied = n;
      return true;
    },
  };
}
