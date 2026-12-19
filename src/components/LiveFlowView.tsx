import { useEffect, useRef, useState } from "react";
import type { FeedEv, FNode, Totals } from "../types";
import { api } from "../api";
import { useThemeTick } from "./charts/live/hooks";
import { IoFlowSankey } from "./charts/viz/flow/IoFlowSankey";
import { EventRain } from "./charts/viz/flow/EventRain";
import { SessionHeatCalendar } from "./charts/viz/flow/SessionHeatCalendar";
import { LoadShareStack } from "./charts/viz/flow/LoadShareStack";
import { rowsFromActivity, rowsFromFeed, type ActivityRow } from "./charts/viz/flow/sessionCalendarData";
import type { ShareSample } from "./charts/viz/flow/loadShareData";
import { appendWindow, dirOf, groupKeyOf } from "./charts/viz/flow/shared";
import "./charts/viz/flow/flow.css";

/** Live "Flow" view: the four file and process I/O views on App's own data (no second frame subscription). */
const CAL_KEEP_MS = 60 * 60_000;
const SHARE_KEEP_MS = 10 * 60_000;
const HISTORY_POLL_MS = 5000;
const EMPTY_FEED: FeedEv[] = [];

export interface LiveFlowViewProps {
  subscribeRoot: (cb: (root: FNode | null) => void) => () => void;
  /** Per-frame feed batches while live (App does not fan these out during replay). */
  subscribeFeed: (cb: (evs: FeedEv[]) => void) => () => void;
  /** App's feed state: the history rows at the playhead during replay. */
  feed: FeedEv[];
  totals: Totals | null;
  paused: boolean;
  /** Replay position in ms, or null when live. */
  playhead: number | null;
  focus: string;
}

export function LiveFlowView({ subscribeRoot, subscribeFeed, feed, totals, paused, playhead, focus }: LiveFlowViewProps) {
  const themeTick = useThemeTick();
  const playing = playhead != null;
  const pausedRef = useRef(paused);
  pausedRef.current = paused;

  const [root, setRoot] = useState<FNode | null>(null);
  // The newest live batch, handed to EventRain once. Cleared when paused or replaying so it is never re-appended.
  const [liveBatch, setLiveBatch] = useState<FeedEv[]>(EMPTY_FEED);
  const [now, setNow] = useState(() => Date.now());
  const [activity, setActivity] = useState<ActivityRow[] | null>(null);
  const calRows = useRef<ActivityRow[]>([]);
  const shareRows = useRef<ShareSample[]>([]);
  const [, bump] = useState(0);
  const since = useRef(Date.now());

  useEffect(() => subscribeRoot((r) => {
    if (!pausedRef.current) setRoot(r);
  }), [subscribeRoot]);

  useEffect(() => subscribeFeed((evs) => {
    if (pausedRef.current || evs.length === 0) return;
    const t = Date.now();
    calRows.current = appendWindow(calRows.current, rowsFromFeed(evs), t, CAL_KEEP_MS);
    const samples: ShareSample[] = evs
      .filter((e) => dirOf(e.op, e.category) !== null)
      .map((e) => ({ t: e.t, drive: groupKeyOf(e.p), prog: e.pr, bytes: e.bytes_unknown ? null : e.b, unknown: e.bytes_unknown === true }));
    shareRows.current = appendWindow(shareRows.current, samples, t, SHARE_KEEP_MS);
    setLiveBatch(evs);
    setNow(t);
    bump((v) => v + 1);
  }), [subscribeFeed]);

  useEffect(() => {
    if (paused || playing) setLiveBatch(EMPTY_FEED);
  }, [paused, playing]);

  // Activity rows from the collector (session calendar). Live: polled every few seconds. Replay: read at the playhead.
  useEffect(() => {
    let cancelled = false;
    const load = () => {
      if (pausedRef.current) return;
      api
        .historyFrame(playhead ?? Date.now(), focus)
        .then((h) => {
          if (!cancelled) setActivity(h.activity.status === "data" ? rowsFromActivity(h.activity.samples) : null);
        })
        .catch(() => {});
    };
    load();
    const id = playing ? null : setInterval(load, HISTORY_POLL_MS);
    return () => {
      cancelled = true;
      if (id != null) clearInterval(id);
    };
  }, [focus, playhead, playing]);

  const drives = totals?.session.drives.map((d) => d.d) ?? [];
  const busiestDrive = drives[0] ?? "E:";
  const endT = playhead ?? now;
  const calendarRows = activity ?? (playing ? [] : calRows.current);
  const shareSamples = playing ? [] : shareRows.current;
  const rainFeed = playing ? feed : liveBatch;

  return (
    <div className="live-flow" role="region" aria-label="Flow">
      <div className="live-flow-wide" key={`sankey-${themeTick}`}>
        <IoFlowSankey root={root} />
      </div>
      <div className="live-flow-wide">
        <EventRain feed={rainFeed} now={endT} />
      </div>
      <div className="live-flow-pair">
        <div key={`cal-${themeTick}`}>
          <SessionHeatCalendar rows={calendarRows} drives={drives.length ? drives : ["E:"]} endT={endT} since={since.current} />
        </div>
        <div key={`share-${themeTick}`}>
          <LoadShareStack samples={shareSamples} drive={busiestDrive} fromT={endT - SHARE_KEEP_MS} toT={endT} bucketMs={5000} />
        </div>
      </div>
    </div>
  );
}
