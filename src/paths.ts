/** Path helpers for both platforms: Linux paths start with "/" and are case-sensitive, Windows paths are drive letters with "\" and ignore case. */

export const isLinuxPath = (p: string): boolean => p.startsWith("/");
const sepOf = (p: string): string => (isLinuxPath(p) ? "/" : "\\");

/** The path without trailing separators ("/" and "C:\" keep theirs). */
export function trimPath(p: string): string {
  if (isLinuxPath(p)) return p.replace(/\/+$/, "") || "/";
  const t = p.replace(/\\+$/, "");
  return /^[A-Za-z]:$/.test(t) ? t + "\\" : t;
}

/** Same path, ignoring a trailing separator; Windows paths also ignore case, Linux paths never do. */
export function samePath(a: string, b: string): boolean {
  if (isLinuxPath(a) !== isLinuxPath(b)) return false;
  const [x, y] = [trimPath(a), trimPath(b)];
  return isLinuxPath(a) ? x === y : x.toLowerCase() === y.toLowerCase();
}

/** The last component ("/" for the root, the drive for a drive root). */
export function baseName(p: string): string {
  const t = trimPath(p);
  if (t === "/") return "/";
  const parts = t.split(sepOf(t)).filter(Boolean);
  return parts[parts.length - 1] ?? t;
}

/** The folder above `p` ("/" stays "/"; the parent of "C:\a" is "C:\"). */
export function parentPath(p: string): string {
  const t = trimPath(p);
  const sep = sepOf(t);
  if (t === "/" || /^[A-Za-z]:\\$/.test(t)) return t;
  const i = t.lastIndexOf(sep);
  if (i < 0) return t;
  if (sep === "/") return i === 0 ? "/" : t.slice(0, i);
  const head = t.slice(0, i);
  return /^[A-Za-z]:$/.test(head) ? head + "\\" : head;
}

/** The last `n` components, joined with the path's own separator. */
export function tailPath(p: string, n: number): string {
  const sep = sepOf(p);
  return p.split(sep).filter(Boolean).slice(-n).join(sep);
}

/** Breadcrumb entries from the root down to `p`. */
export function crumbs(p: string): { label: string; path: string }[] {
  if (isLinuxPath(p)) {
    const out = [{ label: "/", path: "/" }];
    let cur = "";
    for (const part of p.split("/").filter(Boolean)) {
      cur += "/" + part;
      out.push({ label: part, path: cur });
    }
    return out;
  }
  const parts = p.split("\\").filter(Boolean);
  const out: { label: string; path: string }[] = [];
  let cur = "";
  for (const [i, part] of parts.entries()) {
    cur = i === 0 ? part : cur + "\\" + part;
    out.push({ label: part, path: i === 0 && /^[A-Za-z]:$/.test(part) ? part + "\\" : cur });
  }
  return out;
}

/** What a drive-strip chip or table cell shows for a mount point or drive letter. */
export function mountLabel(d: string): string {
  return d === "/" ? "/ (root)" : d;
}
