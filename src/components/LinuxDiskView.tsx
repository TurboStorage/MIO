import { useEffect, useState } from "react";
import { api } from "../api";
import type { LinuxDiskCounters } from "../types";
import { fmtRate } from "../format";
import { linuxDiskRates, visibleLinuxDisks } from "../linuxDiskRates";
import LiveDrivePressure from "./LiveDrivePressure";
import { DriveMeters, linuxInput } from "./DriveMeters";
import { useSeenAge } from "../useFrameAge";
import { STALE_LINUX_MS } from "../readings";
import { appendLinuxDiskSample, linuxDiskHistorySample, linuxDiskSeries, type LinuxDiskSample } from "../linuxDiskHistory";
import { LineChart, cssVar } from "./AxisChart";
import { ChartExport } from "./ChartExport";

type Counter = LinuxDiskCounters;
type Row = { counter: Counter; rates: ReturnType<typeof linuxDiskRates> };

export default function LinuxDiskView() {
  const [rows, setRows] = useState<Row[] | null>(null);
  const [history, setHistory] = useState<Record<string, LinuxDiskSample[]>>({});
  const [error, setError] = useState<string | null>(null);
  const [sel, setSel] = useState<string>("");
  const [showLoops, setShowLoops] = useState(false);
  // Seconds since the last successful poll (a poll that hangs leaves the old numbers on screen).
  const ageMs = useSeenAge(rows, STALE_LINUX_MS);
  useEffect(() => {
    let alive = true;
    let busy = false;
    let previous: { at: number; counters: Counter[] } | null = null;
    const load = async () => {
      if (busy) return;
      busy = true;
      try {
        const counters = await api.linuxDiskSnapshot();
        const at = performance.now();
        const seconds = previous ? (at - previous.at) / 1000 : 0;
        const old = new Map(previous?.counters.map((row) => [`${row.major}:${row.minor}`, row]) ?? []);
        const next = counters.map((counter) => {
          const before = old.get(`${counter.major}:${counter.minor}`);
          return { counter, rates: before ? linuxDiskRates(before, counter, seconds) : null };
        });
        previous = { at, counters };
        if (alive) {
          setRows(next); setError(null);
          setHistory((current) => {
            const updated: Record<string, LinuxDiskSample[]> = {};
            for (const row of next) {
              const key = `${row.counter.major}:${row.counter.minor}`;
              updated[key] = appendLinuxDiskSample(current[key] ?? [], linuxDiskHistorySample(row.rates, row.counter.in_flight));
            }
            return updated;
          });
        }
      } catch (e) { if (alive) { setError(String(e)); previous = null; } }
      finally { busy = false; }
    };
    void load();
    const timer = window.setInterval(load, 2000);
    return () => { alive = false; window.clearInterval(timer); };
  }, []);
  if (error) return <div className="empty" role="alert">Disk counters unavailable: {error}</div>;
  if (!rows) return <div className="empty">Loading Linux disk counters…</div>;
  const key = (c: Counter) => `${c.major}:${c.minor}`;
  const visible = new Set(visibleLinuxDisks(rows.map((row) => row.counter), showLoops).map(key));
  const visibleRows = rows.filter((row) => visible.has(key(row.counter)));
  const chosen = visibleRows.find((r) => key(r.counter) === sel) ?? visibleRows[0];
  const selectedHistory = chosen ? history[key(chosen.counter)] ?? [] : [];
  const diskColors = [cssVar("--read", "#60a5fa"), cssVar("--write", "#f59e0b")];
  return <section className="linux-memory" aria-label="Linux disk counters">
    <h2>Linux disk counters</h2>
    <p className="muted">Rates are estimated from /proc/diskstats. Devices and partitions are separate rows and must not be added together. Latency percentiles, health and temperature are unavailable here.</p>
    <label><input type="checkbox" checked={showLoops} onChange={(e) => setShowLoops(e.target.checked)} /> Show loop devices</label>
    {visibleRows.length === 0 && <div className="empty">No devices to display.</div>}
    {chosen && <>
      <label className="muted">Meters for{" "}
        <select value={key(chosen.counter)} onChange={(e) => setSel(e.target.value)}>
          {visibleRows.map(({ counter }) => <option key={key(counter)} value={key(counter)}>{counter.name} ({key(counter)})</option>)}
        </select>
      </label>
      <DriveMeters kind="linux" input={linuxInput(chosen.rates, chosen.counter.in_flight, ageMs)} />
      <h3>{chosen.counter.name} · live history · last 2 minutes</h3>
      <div className="dk-grid">
        <section className="dk-box"><div className="cb-head"><div className="dk-sub">Read and write throughput</div><ChartExport /></div>
          <LineChart title="Read and write throughput" height={150} stepS={2} yfmt={fmtRate} series={[
            { values: linuxDiskSeries(selectedHistory, "read"), color: diskColors[0], label: "read", noFill: true },
            { values: linuxDiskSeries(selectedHistory, "write"), color: diskColors[1], label: "write", noFill: true },
          ]} />
        </section>
        <section className="dk-box"><div className="cb-head"><div className="dk-sub">Read and write IOPS</div><ChartExport /></div>
          <LineChart title="Read and write IOPS" height={150} stepS={2} yfmt={(v) => v.toFixed(1)} series={[
            { values: linuxDiskSeries(selectedHistory, "readIops"), color: diskColors[0], label: "read", noFill: true },
            { values: linuxDiskSeries(selectedHistory, "writeIops"), color: diskColors[1], label: "write", noFill: true },
          ]} />
        </section>
        <section className="dk-box"><div className="cb-head"><div className="dk-sub">In-flight I/O</div><ChartExport /></div>
          <LineChart title="In-flight I/O" height={150} stepS={2} yfmt={(v) => v.toFixed(0)} series={[
            { values: linuxDiskSeries(selectedHistory, "inFlight"), color: cssVar("--accent", "#22d3ee"), label: "in flight", noFill: true },
          ]} />
        </section>
      </div>
    </>}
    <table><thead><tr><th>Device</th><th>Major:minor</th><th>Read</th><th>Write</th><th>Read IOPS</th><th>Write IOPS</th><th>In flight</th></tr></thead>
      <tbody>{visibleRows.map(({ counter, rates }) => <tr key={`${counter.major}:${counter.minor}`}>
        <td>{counter.name}</td><td>{counter.major}:{counter.minor}</td>
        <td>{rates ? fmtRate(rates.readBytes) : "Unavailable"}</td><td>{rates ? fmtRate(rates.writeBytes) : "Unavailable"}</td>
        <td>{rates ? rates.reads.toFixed(1) : "Unavailable"}</td><td>{rates ? rates.writes.toFixed(1) : "Unavailable"}</td>
        <td>{Number.isSafeInteger(counter.in_flight) ? counter.in_flight : "Unavailable"}</td>
      </tr>)}</tbody>
    </table>
    {visibleRows.map(({ counter }) => <section className="dk-box" key={`${counter.major}:${counter.minor}`}>
      <div className="cb-head"><div className="dk-sub">{counter.name} · live I/O pressure · last 60 samples</div><ChartExport /></div>
      <LiveDrivePressure points={history[`${counter.major}:${counter.minor}`] ?? []} pressureLabel="In-flight I/O" />
    </section>)}
  </section>;
}
