import { useEffect, useState } from "react";
import { api } from "../api";
import { inlineThroughput, loadThroughput, type SeriesOwner, type ThroughputSeries } from "./rowSeries";

/** A saved row's throughput from its series file (inline until the file answers, and when it cannot). Run id 0 or null
 * (a live run) keeps the inline series. */
export function useThroughput(runId: number | null | undefined, owner: SeriesOwner | null | undefined): ThroughputSeries | null {
  const [got, setGot] = useState<{ owner: SeriesOwner; s: ThroughputSeries } | null>(null);
  useEffect(() => {
    if (!owner || !runId) return;
    let live = true;
    loadThroughput(api, runId, owner).then((s) => { if (live) setGot({ owner, s }); });
    return () => { live = false; };
  }, [runId, owner]);
  if (!owner) return null;
  return got && got.owner === owner ? got.s : inlineThroughput(owner);
}
