import { memo, useEffect, useRef, useState } from "react";
import { api } from "../api";
import type { BenchRunSummary, HealthCounters } from "../types";
import { benchItem, captureItem, historyItem, lateDropsItem, lossItems, offlineItem, type HealthItem } from "../health";
import type { OfflineNotice } from "../types";
import { latestOnly } from "../drivePick";

/**
 * Health strip: capture events/s, ETW lost buffers (Windows) or the collector's lost events (Linux), late disk drops, history database state and size, and the last
 * benchmark's outcome. Polls health + history_state every 2 s (one poll at a time, late replies dropped). The bench
 * list is read once, then only while the Benchmark view is open. Values come from health.ts (checked in Node).
 * Not a live region: screen readers hear only level changes, through the hidden polite region below.
 */
export const HealthStrip = memo(function HealthStrip({ statusError, benchActive, platform, paused }: { statusError?: string | null; benchActive: boolean; platform?: "linux" | "windows"; paused?: boolean }) {
  const [items, setItems] = useState<HealthItem[]>([]);
  const [announce, setAnnounce] = useState("");
  const prev = useRef<{ c: HealthCounters | null; t: number }>({ c: null, t: 0 });
  const bench = useRef<BenchRunSummary[] | null>(null);
  const notices = useRef<OfflineNotice[] | null>(null);
  const levels = useRef<Map<string, string>>(new Map());
  const errRef = useRef(statusError);
  errRef.current = statusError;
  const benchRef = useRef(benchActive);
  benchRef.current = benchActive;
  const platformRef = useRef(platform);
  platformRef.current = platform;
  const pausedRef = useRef(paused);
  pausedRef.current = paused;

  useEffect(() => {
    let alive = true;
    let busy = false;
    let tick = 0;
    const order = latestOnly();
    const poll = async () => {
      if (busy) return; // the previous poll has not answered yet
      busy = true;
      const n = order.begin();
      const t = performance.now();
      try {
        const [c, h] = await Promise.all([api.health().catch(() => null), api.historyState().catch(() => null)]);
        if ((tick++ === 0 || (benchRef.current && tick % 5 === 0)) && alive) bench.current = await api.benchSummaries().catch(() => bench.current);
        // The look at start runs in the background; a warning also resolves when its disk is seen online: ask often at first.
        if ((tick <= 30 || tick % 30 === 0) && alive) notices.current = await api.offlineNotices().catch(() => notices.current);
        if (!alive || !order.accept(n)) return;
        const p = prev.current;
        const next = [captureItem(p.c, c, t - p.t, errRef.current, pausedRef.current), ...lossItems(platformRef.current, p.c, c), lateDropsItem(p.c, c), historyItem(h), benchItem(bench.current, notices.current), ...(offlineItem(notices.current) ? [offlineItem(notices.current) as HealthItem] : [])];
        prev.current = { c, t };
        setItems(next);
        // Announce only items whose level changed (not every new number).
        const changed = next.filter((it) => {
          const was = levels.current.get(it.id);
          levels.current.set(it.id, it.level);
          return was !== undefined && was !== it.level;
        });
        if (changed.length) setAnnounce(changed.map((it) => `${it.label}: ${it.value}`).join(". "));
      } finally {
        busy = false;
      }
    };
    poll();
    const id = setInterval(poll, 2000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, []);

  // Opening the Benchmark view reads the bench list at once.
  useEffect(() => {
    if (!benchActive) return;
    let alive = true;
    api
      .benchSummaries()
      .then((r) => alive && (bench.current = r))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [benchActive]);

  if (!items.length) return null;
  return (
    <>
      <section className="health-strip" aria-label="Capture and bench status">
        {items.map((it) => (
          <span key={it.id} className={"hs-item hs-" + it.level} title={it.title}>
            <span className="hs-dot" aria-hidden />
            <span className="hs-label">{it.label}</span>
            <span className="hs-value mono">{it.value}</span>
            <span className="sr-only"> ({it.level === "na" ? "not available" : it.level === "bad" ? "problem" : it.level === "warn" ? "warning" : "ok"})</span>
          </span>
        ))}
      </section>
      <div className="sr-only" aria-live="polite">
        {announce}
      </div>
    </>
  );
});
