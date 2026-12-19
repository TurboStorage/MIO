import { useEffect, useState } from "react";
import { api } from "./api";
import type { RawIdentity } from "./types";

/** How long the typed disk number must stay put before its identity is read (typing "12" does not read "1" first). */
export const RAW_IDENTITY_SETTLE_MS = 300;

/**
 * The read-only identity of a typed physical drive number. Null until the read returns for that exact number, and null when
 * the read fails (the caller then shows no identity; the run's own gates still check the drive).
 */
export function useRawIdentity(diskNumber: number | null | undefined): RawIdentity | null {
  const [state, setState] = useState<{ n: number; id: RawIdentity } | null>(null);
  useEffect(() => {
    if (diskNumber == null) return;
    let alive = true;
    const timer = window.setTimeout(() => {
      api.benchRawIdentity(diskNumber).then(
        (id) => alive && setState({ n: diskNumber, id }),
        () => alive && setState(null),
      );
    }, RAW_IDENTITY_SETTLE_MS);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [diskNumber]);
  return diskNumber != null && state && state.n === diskNumber ? state.id : null;
}
