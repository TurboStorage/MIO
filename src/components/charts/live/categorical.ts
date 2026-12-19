// Categorical hues for the live charts that need a fixed identity per series (processes in WhoLoads). Order is fixed:
// slot i always means the same hue, and a series never takes a generated hue. Values are the dataviz palette
// (references/palette.md) categorical slots 1 to 6 for dark; light is adjusted as noted below. The palette uses its own hues, not the app's --read/--write (those mean direction).
// Light set: the palette's light hues, each darkened along its own hue until it reaches 3:1 on the app's light surface
// (#e7e9ef). The palette values are for a white surface and fail there (yellow was 1.9:1). Checked in live-colors.test.mjs.
export const CAT_LIGHT = ["#257de0", "#d26229", "#009376", "#ae7800", "#5b6b82", "#008a17"];
export const CAT_DARK = ["#338ced", "#e76624", "#00a888", "#d28e05", "#8b98a9", "#0aac23"];

/** Hue for slot i (0-based). Past the palette the last slot is reused; WhoLoads caps its series at six, so this does not happen. */
export function catHue(i: number, dark: boolean): string {
  const set = dark ? CAT_DARK : CAT_LIGHT;
  return set[Math.max(0, Math.min(set.length - 1, i))];
}
