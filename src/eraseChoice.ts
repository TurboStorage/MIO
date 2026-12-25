import type { EraseChoice, EraseOptions } from "./api";

/**
 * Said after every finished erase. Measured with a power analyzer: a drive reported a crypto erase done after 0.15 s and worked
 * until 54.9 s after the command. MapIO cannot see all of this work (bench/idle_wait.rs).
 */
export const KEEP_POWERED = "Keep the drive powered for at least five minutes: one drive worked on for 55 seconds after it had reported done, and a larger or fuller drive may take longer.";

/** The erase that runs: the one picked while the drive offers it, else the first one it offers. Null when it offers none. */
export function chosenErase(offer: EraseOptions | null, picked: EraseChoice | null): EraseChoice | null {
  if (!offer) return null;
  return (offer.options.find((o) => o.id === picked) ?? offer.options[0])?.id ?? null;
}

/** The label of an erase that has not been proven on a real drive on this system yet, for the chosen erase; else null. */
export function experimentalNote(offer: EraseOptions | null, chosen: EraseChoice | null): string | null {
  return offer?.options.find((o) => o.id === chosen)?.experimental ?? null;
}
