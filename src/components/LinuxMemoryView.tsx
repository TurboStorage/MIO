import { api } from "../api";
import { useEffect, useState } from "react";
import { fmtBytes } from "../format";
import type { LinuxMemoryFrame } from "../types";
import { appendLinuxMemorySample, linuxMemorySeries, type LinuxMemorySample } from "../linuxMemoryHistory";
import { LineChart, cssVar } from "./AxisChart";
import EndDialog, { type Victim } from "./EndProcess";
import { ChartExport } from "./ChartExport";
import { lineSeriesRows } from "../export/chartRows";

const size = (value: number | null) => value == null ? "Unavailable" : fmtBytes(value);
const rate = (value: number | null, unit: string) => value == null ? "Unavailable" : `${new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 }).format(value)} ${unit}`;

/** Linux measurements keep unavailable values separate from zero and do not label anonymous RSS as private. */
export default function LinuxMemoryView() {
  const [frame, setFrame] = useState<LinuxMemoryFrame | null>(null);
  const [history, setHistory] = useState<LinuxMemorySample[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [ending, setEnding] = useState<Victim | null>(null);
  useEffect(() => {
    let alive = true;
    let busy = false;
    const load = async () => {
      if (busy) return;
      busy = true;
      try {
        const next = await api.linuxMemorySnapshot();
        if (alive) { setFrame(next); setHistory((old) => appendLinuxMemorySample(old, next)); setError(null); }
      } catch (e) {
        if (alive) setError(String(e));
      } finally { busy = false; }
    };
    void load();
    const timer = window.setInterval(load, 2000);
    return () => { alive = false; window.clearInterval(timer); };
  }, []);

  if (error) return <div className="empty" role="alert">Memory readings unavailable: {error}</div>;
  if (!frame) return <div className="empty">Loading Linux memory readings…</div>;
  const { memory, vmstat, processes } = frame;
  const rows = [...(processes?.processes ?? [])].sort((a, b) => (b.resident ?? -1) - (a.resident ?? -1)).slice(0, 100);
  const values: [string, number | null][] = [
    ["Total", memory.total], ["Available", memory.available], ["Free", memory.free], ["File cache", memory.cached],
    ["Dirty", memory.dirty], ["Writeback", memory.writeback], ["Slab", memory.slab], ["Committed", memory.committed], ["Commit limit", memory.commit_limit], ["Swap total", memory.swap_total], ["Swap free", memory.swap_free],
  ];
  return (
    <section className="linux-memory" aria-label="Linux memory">
      <h2>Linux memory</h2>
      <p className="muted">Read from /proc/meminfo, /proc/vmstat, and process status. Anonymous plus shared-memory RSS is not private memory.</p>
      <div className="stats linux-memory-stats">{values.map(([label, value]) => <span className="stat" key={label}><b>{size(value)}</b> {label}</span>)}</div>
      <h3>Memory history · last 2 minutes · 2 s samples</h3>
      <div className="dk-grid">
        <section className="dk-box"><div className="cb-head"><div className="dk-sub">Available and file cache</div><ChartExport
          title="Linux available and file cache"
          rows={() => lineSeriesRows({
            stepS: 2,
            unitLabel: "B",
            series: [
              { label: "available", values: linuxMemorySeries(history, "available") },
              { label: "file cache", values: linuxMemorySeries(history, "cached") },
            ],
          })}
        /></div>
          <LineChart title="Available and file cache" height={145} stepS={2} yfmt={fmtBytes} series={[
            { values: linuxMemorySeries(history, "available"), color: cssVar("--accent", "#22d3ee"), label: "available", noFill: true },
            { values: linuxMemorySeries(history, "cached"), color: cssVar("--read", "#60a5fa"), label: "file cache", noFill: true },
          ]} />
        </section>
        <section className="dk-box"><div className="cb-head"><div className="dk-sub">Swap used</div><ChartExport
          title="Linux swap used"
          rows={() => lineSeriesRows({
            stepS: 2,
            unitLabel: "B",
            series: [{ label: "swap used", values: linuxMemorySeries(history, "swapUsed") }],
          })}
        /></div>
          <LineChart title="Swap used" height={145} stepS={2} yfmt={fmtBytes} series={[
            { values: linuxMemorySeries(history, "swapUsed"), color: cssVar("--write", "#f59e0b"), label: "swap used", noFill: true },
          ]} />
        </section>
      </div>
      <h3>Paging and faults</h3>
      {frame.vmstat_error && <p className="muted">Paging and fault readings unavailable: {frame.vmstat_error}</p>}
      <div className="stats linux-memory-stats">
        <span className="stat"><b>{rate(vmstat.page_in_kib_per_second, "KiB/s")}</b> Page-in</span>
        <span className="stat"><b>{rate(vmstat.page_out_kib_per_second, "KiB/s")}</b> Page-out</span>
        <span className="stat"><b>{rate(vmstat.faults_per_second, "/s")}</b> Page faults</span>
        <span className="stat"><b>{rate(vmstat.major_faults_per_second, "/s")}</b> Major faults</span>
      </div>
      <div className="dk-grid">
        <section className="dk-box"><div className="cb-head"><div className="dk-sub">Paging throughput</div><ChartExport
          title="Linux paging throughput"
          rows={() => lineSeriesRows({
            stepS: 2,
            unitLabel: "KiB/s",
            series: [
              { label: "page-in", values: linuxMemorySeries(history, "pageInKiBPerSecond") },
              { label: "page-out", values: linuxMemorySeries(history, "pageOutKiBPerSecond") },
            ],
          })}
        /></div>
          <LineChart title="Paging throughput" height={145} stepS={2} yfmt={(v) => `${v.toFixed(0)} KiB/s`} series={[
            { values: linuxMemorySeries(history, "pageInKiBPerSecond"), color: cssVar("--read", "#60a5fa"), label: "page-in", noFill: true },
            { values: linuxMemorySeries(history, "pageOutKiBPerSecond"), color: cssVar("--write", "#f59e0b"), label: "page-out", noFill: true },
          ]} />
        </section>
        <section className="dk-box"><div className="cb-head"><div className="dk-sub">Page faults</div><ChartExport
          title="Linux page faults"
          rows={() => lineSeriesRows({
            stepS: 2,
            unitLabel: "/s",
            series: [{ label: "faults", values: linuxMemorySeries(history, "faultsPerSecond") }],
          })}
        /></div>
          <LineChart title="Page faults" height={145} stepS={2} yfmt={(v) => `${v.toFixed(0)} /s`} series={[
            { values: linuxMemorySeries(history, "faultsPerSecond"), color: cssVar("--accent", "#22d3ee"), label: "faults", noFill: true },
          ]} />
        </section>
      </div>
      <h3>Processes</h3>
      {frame.process_error && <p role="alert">Process list unavailable: {frame.process_error}</p>}
      {processes && processes.unavailable > 0 && <p className="muted">{processes.unavailable} process entries could not be read.</p>}
      {processes && <table><thead><tr><th>Process</th><th>PID</th><th>Resident</th><th>Anonymous + shared RSS</th><th>Peak resident</th><th>Action</th></tr></thead>
        <tbody>{rows.map((p) => <tr key={p.pid}><td>{p.name}</td><td>{p.pid}</td><td>{size(p.resident)}</td><td>{size(p.anonymous_and_shmem)}</td><td>{size(p.peak)}</td><td><button className="btn" onClick={() => setEnding({ pid: p.pid, name: p.name })}>End…</button></td></tr>)}</tbody>
      </table>}
      {ending && <EndDialog victims={[ending]} what="memory" onClose={() => setEnding(null)} />}
    </section>
  );
}
