
export function readPref<T extends string>(k: string, d: T): T {
  try {
    return (localStorage.getItem(k) as T) || d;
  } catch {
    return d;
  }
}
export function writePref(k: string, v: string) {
  try {
    localStorage.setItem(k, v);
  } catch {
    /* storage unavailable */
  }
}
