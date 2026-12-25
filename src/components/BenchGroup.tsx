import type { BenchRun, DriveInfo } from "../types";
import { normDrive } from "../drivePick";
import { hasResult } from "../benchValidity";

/** Progress of one drive inside a multi-drive run. */
export interface GroupMember {
  drive: string;
  step: string;
  ended: boolean;
  error?: string;
}

/** Choose more drives to test together with the main target, and whether they run one after another or at once. */
export function GroupPicker({
  target,
  drives,
  extra,
  onExtra,
  parallel,
  onParallel,
  disabled,
}: {
  target: string;
  drives: DriveInfo[];
  extra: string[];
  onExtra: (d: string[]) => void;
  parallel: boolean;
  onParallel: (p: boolean) => void;
  disabled: boolean;
}) {
  const others = drives.filter((d) => normDrive(d.d) !== normDrive(target) && !d.virtual_mount);
  if (!others.length) return null;
  const toggle = (d: string) => onExtra(extra.includes(d) ? extra.filter((x) => x !== d) : [...extra, d]);
  return (
    <div className="br-group" role="group" aria-label="Test more drives together with the target">
      <span className="small dim">Also test:</span>
      {others.map((d) => (
        <label key={d.d} className="be-chk" title={`${d.label || d.d} · ${d.fs || "file system unknown"}`}>
          <input type="checkbox" checked={extra.includes(d.d)} onChange={() => toggle(d.d)} disabled={disabled} /> <span className="mono">{d.d}</span>
        </label>
      ))}
      {extra.length > 0 && (
        <span className="br-group-mode">
          <label className="be-chk" title="Each drive runs the whole profile in turn. Every drive is saved as its own run, linked to the others.">
            <input type="radio" name="grp-mode" checked={!parallel} onChange={() => onParallel(false)} disabled={disabled} /> One after another
          </label>
          <label className="be-chk" title="All drives run together and start each test at the same moment: shows what they do to each other (PCIe lanes, chipset link, CPU, memory). Needs enough free CPU cores.">
            <input type="radio" name="grp-mode" checked={parallel} onChange={() => onParallel(true)} disabled={disabled} /> All at the same time
          </label>
        </span>
      )}
    </div>
  );
}

/** What each drive of a running group is doing. */
export function GroupLive({ members, count }: { members: Record<number, GroupMember>; count: number }) {
  const rows = Array.from({ length: count }, (_, i) => members[i]);
  return (
    <div className="br-prog dk-box">
      <div className="dk-sub">Multi-drive run</div>
      {rows.map((m, i) => (
        <div key={i} className={m?.error ? "br-err" : "small"}>
          <span className="mono">{m?.drive ?? "…"}</span> · {m ? m.step : "waiting"}
        </div>
      ))}
    </div>
  );
}

/** Side-by-side results of the runs that belong to one group, with a combined column when they ran at the same time. */
export function GroupSummary({ shown, history, spd }: { shown: BenchRun; history: BenchRun[]; spd: (bps: number) => string }) {
  const g = shown.group;
  if (!g) return null;
  const runs = history.filter((r) => r.group?.id === g.id).sort((a, b) => (a.group?.index ?? 0) - (b.group?.index ?? 0));
  if (runs.length < 2) return null;
  const final = (r: BenchRun) => r.results.filter((t) => !t.name.endsWith("(first try)"));
  const names = final(runs[0]).map((t) => t.name);
  const by = (r: BenchRun, name: string) => final(r).find((t) => t.name === name);
  return (
    <div className="dk-box br-group-sum">
      <div className="dk-sub">
        This run was part of a multi-drive group · {g.parallel ? "all drives at the same time" : "one drive after another"}
        {g.parallel ? " · the combined column adds the drives together" : ""}
      </div>
      <table className="bn-table">
        <thead>
          <tr>
            <th>Test</th>
            {runs.map((r) => (
              <th key={r.id} className="mono">{r.drive}</th>
            ))}
            {g.parallel && <th>Combined</th>}
          </tr>
        </thead>
        <tbody>
          {names.map((n) => {
            const cells = runs.map((r) => by(r, n));
            const sumBps = cells.reduce((a, c) => a + (c?.mbps ?? 0), 0);
            const sumIops = cells.reduce((a, c) => a + (c?.iops ?? 0), 0);
            return (
              <tr key={n}>
                <td>{n}</td>
                {cells.map((c, i) => (
                  <td key={i} className="mono">{c ? (hasResult(c.flags) ? `${spd(c.mbps)} · ${Math.round(c.iops).toLocaleString()} IOPS` : "No result") : "—"}</td>
                ))}
                {g.parallel && <td className="mono">{`${spd(sumBps)} · ${Math.round(sumIops).toLocaleString()} IOPS`}</td>}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
