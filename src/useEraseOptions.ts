import { useEffect, useState } from "react";
import { api, type EraseOptions } from "./api";

export interface EraseOffer {
  /** Null while the drive is read and when it could not be read. */
  offer: EraseOptions | null;
  /** Why the drive could not be read. */
  error: string | null;
}

const NOTHING: EraseOffer = { offer: null, error: null };

/** The secure erases one drive offers, read from the drive itself (read only). A new number or serial starts over. */
export function useEraseOptions(diskNumber: number | null | undefined, serial: string | null | undefined, readAgain: unknown = 0): EraseOffer {
  const key = diskNumber != null && serial ? `${diskNumber}|${serial}` : null;
  const [state, setState] = useState<{ key: string; value: EraseOffer } | null>(null);
  useEffect(() => {
    if (key == null || diskNumber == null || !serial) return;
    let alive = true;
    api.eraseOptions(diskNumber, serial).then(
      (offer) => alive && setState({ key, value: { offer, error: null } }),
      (e) => alive && setState({ key, value: { offer: null, error: String(e) } }),
    );
    return () => {
      alive = false;
    };
  }, [key, diskNumber, serial, readAgain]);
  return state && state.key === key ? state.value : NOTHING;
}
