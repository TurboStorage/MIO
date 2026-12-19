/**
 * Type-scale tokens for code that draws text itself (canvas `font`, Pixi `TextStyle`, cssText).
 * The CSS custom properties --fs-xs..--fs-2xl in styles.css are the one scale; this reads them so a canvas
 * label is the same size as the DOM text beside it. The fallbacks match styles.css and are used when no document exists.
 */
export const FS_FALLBACK = { xs: 11, sm: 12, base: 13, lg: 15, xl: 18, "2xl": 24 } as const;

export type FsToken = keyof typeof FS_FALLBACK;

export function fsPx(token: FsToken): number {
  if (typeof document === "undefined" || typeof getComputedStyle !== "function") return FS_FALLBACK[token];
  const v = parseFloat(getComputedStyle(document.documentElement).getPropertyValue(`--fs-${token}`));
  return Number.isFinite(v) && v > 0 ? v : FS_FALLBACK[token];
}
