import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { fmtBytes } from "../format";
import type { LinuxGpuAdapters, LinuxGpuFrame } from "../types";
import { appendLinuxGpuSample, linuxGpuActivitySample, linuxGpuSeriesLabel } from "../linuxGpuHistory";
import { LineChart, cssVar } from "./AxisChart";
import { ChartExport } from "./ChartExport";
import { lineSeriesRows } from "../export/chartRows";

const MIB = 1048576;
const text = (value: number | null, digits: number, unit: string) => value == null ? "Unavailable" : `${value.toFixed(digits)} ${unit}`;
const bytes = (value: number | null) => value == null ? "Unavailable" : fmtBytes(value);

type AdapterRow = { key: string; name: string; util: number | null; temp: number | null; clock: number | null; power: number | null; vramUsed: number | null; vramTotal: number | null };

/** One row per adapter: sysfs cards (i915, xe, amdgpu) and NVIDIA rows from nvidia-smi. Unavailable stays unavailable, never zero. */
function adapterRows(a: LinuxGpuAdapters): AdapterRow[] {
  const sysfs = a.adapters.map((g) => ({ key: `sysfs:${g.card}`, name: g.card, util: g.util, temp: g.temp_c, clock: g.freq_mhz, power: g.power_w, vramUsed: g.vram_used, vramTotal: g.vram_total }));
  const nvidia = a.nvidia.map((g) => ({ key: `nvidia:${g.index}`, name: g.name, util: g.util, temp: g.temp_c, clock: g.clock_mhz, power: g.power_w, vramUsed: g.vram_used_mib == null ? null : g.vram_used_mib * MIB, vramTotal: g.vram_total_mib == null ? null : g.vram_total_mib * MIB }));
  return [...sysfs, ...nvidia];
}

export default function LinuxGpuView() {
  const [frame, setFrame] = useState<LinuxGpuFrame | null>(null);
  const [history, setHistory] = useState<Record<string, number>[]>([]);
  const previous = useRef<{ frame: LinuxGpuFrame; at: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [adapters, setAdapters] = useState<LinuxGpuAdapters | null>(null);
  const [adapterError, setAdapterError] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    let busy = false;
    const load = async () => {
      if (busy) return;
      busy = true;
      try {
        const next = await api.linuxGpuClients();
        if (alive) {
          const now = performance.now();
          const old = previous.current;
          const sample = linuxGpuActivitySample(old?.frame ?? null, next, old ? (now - old.at) / 1000 : 0);
          previous.current = { frame: next, at: now };
          setFrame(next); setHistory((rows) => appendLinuxGpuSample(rows, sample)); setError(null);
        }
      } catch (e) { if (alive) setError(String(e)); }
      finally { busy = false; }
    };
    const loadAdapters = async () => {
      try {
        const next = await api.linuxGpuAdapters();
        if (alive) { setAdapters(next); setAdapterError(null); }
      } catch (e) { if (alive) setAdapterError(String(e)); }
    };
    void load();
    void loadAdapters();
    const timer = window.setInterval(() => { void load(); void loadAdapters(); }, 5000);
    return () => { alive = false; window.clearInterval(timer); };
  }, []);

  if (error) return <div className="empty" role="alert">GPU client readings unavailable: {error}</div>;
  if (!frame) return <div className="empty">Loading Linux GPU clients…</div>;
  const seriesKeys = [...new Set(history.flatMap((sample) => Object.keys(sample)))];
  const palette = [cssVar("--accent", "#22d3ee"), cssVar("--read", "#60a5fa"), cssVar("--write", "#f59e0b"), cssVar("--danger-text", "#f87171"), "#94a3b8", "#34d399"];
  const rows = adapters ? adapterRows(adapters) : [];
  return <section className="linux-memory" aria-label="Linux GPU clients">
    <h2>Linux GPU clients</h2>
    <p className="muted">Readable DRM client counters from /proc. Without a PCI identity the same client may appear on multiple device nodes. Engine time below is measured client activity, not a device-wide utilization percentage.</p>
    {(frame.inaccessible_processes > 0 || frame.inaccessible_descriptors > 0 || frame.unidentifiable_clients > 0) &&
      <p className="muted">Could not inspect {frame.inaccessible_processes} processes and {frame.inaccessible_descriptors} descriptors; {frame.unidentifiable_clients} clients lacked an identity.</p>}
    <h3>GPU adapters</h3>
    <p className="muted">Core clock and board power come from the i915 or xe card and its hwmon sensor; NVIDIA rows come from nvidia-smi, read-only with a five-second limit (no rows when the tool is absent). A card can appear twice when both readers see it.</p>
    {adapterError && <p role="alert">Adapter readings unavailable: {adapterError}</p>}
    {adapters && rows.length === 0 && <p>No adapter readings were found.</p>}
    {rows.length > 0 && <table><thead><tr><th>Adapter</th><th>Utilization</th><th>Temperature</th><th>Core clock</th><th>Power</th><th>VRAM used</th><th>VRAM total</th></tr></thead>
      <tbody>{rows.map((r) => <tr key={r.key}>
        <td>{r.name}</td><td>{text(r.util, 0, "%")}</td><td>{text(r.temp, 0, "°C")}</td><td>{text(r.clock, 0, "MHz")}</td><td>{text(r.power, 1, "W")}</td><td>{bytes(r.vramUsed)}</td><td>{bytes(r.vramTotal)}</td>
      </tr>)}</tbody>
    </table>}
    <h3>GPU engine activity · last 2.5 minutes · 5 s samples</h3>
    <p className="muted">Engine time per elapsed second, grouped by device, driver, and engine. This is measured client activity, not a device-wide utilization percentage.</p>
    {seriesKeys.length === 0 ? <p>No engine time counters are available to chart.</p> :
      <div className="dk-grid one"><section className="dk-box">
        <div className="cb-head"><ChartExport
          title="Linux GPU engine activity"
          rows={() => lineSeriesRows({
            stepS: 5,
            unitLabel: "s/s",
            series: seriesKeys.slice(0, 12).map((k) => ({
              label: linuxGpuSeriesLabel(k),
              values: history.map((sample) => sample[k] ?? Number.NaN),
            })),
          })}
        /></div>
        <LineChart title="GPU engine activity" height={190} stepS={5} yfmt={(v) => `${v.toFixed(2)} s/s`} series={seriesKeys.slice(0, 12).map((key, i) => ({
          values: history.map((sample) => sample[key] ?? Number.NaN), color: palette[i % palette.length], label: linuxGpuSeriesLabel(key), noFill: true,
        }))} />
        {seriesKeys.length > 12 && <p className="muted">Showing 12 of {seriesKeys.length} observed engine series.</p>}
      </section></div>}
    {frame.clients.length === 0 ? <p>No identifiable readable DRM clients were observed.</p> :
      <table><thead><tr><th>Device</th><th>Driver</th><th>Client</th><th>Observed PID</th><th>Engine time (cumulative)</th><th>Reported memory</th></tr></thead>
        <tbody>{frame.clients.map(({ pid, device, client }) => <tr key={`${device}:${client.driver}:${client.client_id}`}>
          <td>{device}</td><td>{client.driver}</td><td>{client.client_id}</td><td>{pid}</td>
          <td>{Object.entries(client.engines_ns).map(([name, ns]) => `${name}: ${(ns / 1e9).toFixed(2)} s`).join(", ") || "Unavailable"}</td>
          <td>{Object.entries(client.memory_bytes).map(([name, b]) => `${name}: ${fmtBytes(b)}`).join(", ") || "Unavailable"}</td>
        </tr>)}</tbody>
      </table>}
  </section>;
}
