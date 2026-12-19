import { useEffect, useRef, useState } from "react";
import type { Session, DiskFrame } from "../types";
import { fmtBytes, fmtCount, fmtRate } from "../format";
import { normDrive } from "../drivePick";
import { fmtUs } from "../components/disks/units";

export function fmtDur(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h ? `${h} h ${m} min` : m ? `${m} min ${s % 60} s` : `${s} s`;
}

/** Everything read and written since MapIO started; click for the breakdown and a reset. */
export function SessionStat({ s, onReset, disks = [] }: { s: Session | undefined; onReset: () => void; disks?: DiskFrame[] }) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && setOpen(false);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);
  if (!s) return null;
  const max = Math.max(1, ...s.drives.map((d) => d.rb + d.wb));
  return (
    <div className="sess" ref={ref}>
      <button className={"sess-btn" + (open ? " on" : "")} aria-expanded={open} onClick={() => setOpen((o) => !o)} title="Data moved this session (click for breakdown)">
        <span className="sess-lbl">Session</span>
        <span className="sess-r mono">↓ {fmtBytes(s.rb)}</span>
        <span className="sess-w mono">↑ {fmtBytes(s.wb)}</span>
        {s.drives
          .filter((d) => !!normDrive(d.d) && d.rb + d.wb > 0)
          .slice(0, 3)
          .map((d) => {
            // Live queue depth and blended latency of the disk behind this letter (the Disks view's own numbers).
            const frame = disks.find((f) => f.letters.some((l) => normDrive(l) === normDrive(d.d)));
            const ops = frame ? frame.now.r_iops + frame.now.w_iops : 0;
            const lat = frame && ops > 0 ? (frame.now.r_avg * frame.now.r_iops + frame.now.w_avg * frame.now.w_iops) / ops : 0;
            return (
              <span key={d.d} className="sess-dchip mono">
                <b>{d.d}</b>
                <span className="sess-r">↓{fmtBytes(d.rb)}</span>
                <span className="sess-w">↑{fmtBytes(d.wb)}</span>
                {frame && <span className="sess-q" title="Queue depth now · blended average latency">QD {frame.qd_now.toFixed(frame.qd_now < 10 ? 1 : 0)} · {fmtUs(lat)}</span>}
              </span>
            );
          })}
      </button>
      {open && (
        <div className="sess-pop glass strong" role="dialog" aria-label="Data moved this session">
          <div className="sess-head">
            <b>Data moved this session</b>
            <span className="dim">
              since {new Date(s.since).toLocaleTimeString()} · {fmtDur(Date.now() - s.since)}
            </span>
          </div>
          <div className="sess-grid">
            <span className="k read">Read</span>
            <span className="mono read">{fmtBytes(s.rb)}</span>
            <span className="mono dim">{fmtCount(s.ro)} ops</span>
            <span className="k write">Written</span>
            <span className="mono write">{fmtBytes(s.wb)}</span>
            <span className="mono dim">{fmtCount(s.wo)} ops</span>
            <span className="k">Total</span>
            <span className="mono">{fmtBytes(s.rb + s.wb)}</span>
            <span className="mono dim">avg {fmtRate((s.rb + s.wb) / Math.max(1, (Date.now() - s.since) / 1000))}</span>
            <span className="k">Deleted</span>
            <span className="mono">{fmtCount(s.dl)}</span>
            <span className="mono dim">files</span>
            <span className="k">Renamed</span>
            <span className="mono">{fmtCount(s.rn)}</span>
            <span className="mono dim">files</span>
          </div>
          {s.drives.length > 0 && (
            <div className="sess-drives">
              {s.drives.slice(0, 8).map((d) => (
                <div key={d.d} className="sess-drive">
                  <span className="sess-dn">{d.d || "?"}</span>
                  <span className="sess-bar">
                    <i className="r" style={{ width: `${(d.rb / max) * 100}%` }} />
                    <i className="w" style={{ width: `${(d.wb / max) * 100}%` }} />
                  </span>
                  <span className="mono read">↓{fmtBytes(d.rb)}</span>
                  <span className="mono write">↑{fmtBytes(d.wb)}</span>
                </div>
              ))}
            </div>
          )}
          <div className="sess-foot">
            <span className="dim">Counts what MapIO shows, after the noise filters.</span>
            <button
              className="btn"
              onClick={() => {
                onReset();
                setOpen(false);
              }}
            >
              Reset
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

export function Rate({ value, kind, reducedMotion }: { value: number; kind: "read" | "write"; reducedMotion?: boolean }) {
  const [shown, setShown] = useState(value);
  const cur = useRef(value);
  useEffect(() => {
    if (reducedMotion) {
      cur.current = value;
      setShown(value);
      return;
    }
    let raf = 0;
    const from = cur.current;
    const t0 = performance.now();
    const tick = (t: number) => {
      const e = Math.min(1, (t - t0) / 350);
      const v = from + (value - from) * (1 - Math.pow(1 - e, 3));
      cur.current = v;
      setShown(v);
      if (e < 1) raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [value, reducedMotion]);
  return (
    <span className={"stat " + kind}>
      <span className="arrow" aria-hidden>
        {kind === "read" ? "↓" : "↑"}
      </span>
      <span className="mono">{fmtRate(shown)}</span>
      <span className="sr-only">{kind}</span>
    </span>
  );
}
