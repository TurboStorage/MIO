import { ChartExport } from "./ChartExport";
import { useState } from "react";
import type { BenchResult } from "../types";
import type { DpRecoveryBurst } from "../driveProfile";
import { bufferDemand, firstObserved, latencyCurve, recoveryCurve, recoveryEstimates, rateAssessment, repeatStats, rollingFloor, stallBounds, writeCurve } from "../consumerMetrics";

function Curve({points, label, line = false}: {points: {x:number; y:number}[]; label:string; line?:boolean}) {
  if (!points.length) return null;
  const maxX = points.reduce((v,p) => Math.max(v,p.x),0) || 1;
  const maxY = points.reduce((v,p) => Math.max(v,p.y),0) || 1;
  const x = (v:number) => 70 + 595 * v / maxX;
  const y = (v:number) => 173 - 150 * v / maxY;
  const fmt = (n:number) => String(Number(n.toPrecision(4)));
  return <figure style={{margin:8,flex:"1 1 340px",minWidth:0}}>
    <figcaption>{label} <ChartExport title={label} rows={() => ({headers:label.includes("idle") ? ["idle_s","recovered_GB"] : line ? ["written_GB","write_MBps"] : ["write_MBps","read_p99_us"],rows:points.map(p => [p.x,p.y])})}/></figcaption>
    <svg role="img" aria-label={label} viewBox="0 0 710 204" width="100%" style={{maxWidth:880}}>
      {[0,.25,.5,.75,1].map(t => <g key={t} fill="currentColor" style={{fontSize:"var(--fs-xs)"}}>
        <path stroke="currentColor" opacity=".22" d={`M70 ${y(t*maxY)} H665`}/>
        <text x={62} y={y(t*maxY)+4} textAnchor="end">{fmt(t*maxY)}</text>
        <text x={x(t*maxX)} y={194} textAnchor="middle">{fmt(t*maxX)}</text>
      </g>)}
      {line && points.length > 1 ? <polyline fill="none" stroke="currentColor" strokeWidth="1.8" points={points.map(p => x(p.x)+","+y(p.y)).join(" ")}/>
        : points.map((p,i) => <circle key={i} cx={x(p.x)} cy={y(p.y)} r={4} fill="currentColor"><title>{fmt(p.x)} · {fmt(p.y)}</title></circle>)}
    </svg>
  </figure>;
}

export function RecoveryChart({bursts,fullPass}: {bursts:DpRecoveryBurst[];fullPass?:boolean}) {
  const points = recoveryCurve(bursts);
  const {intervals,times} = recoveryEstimates(points);
  if (!points.length) return <p>No usable cache transition. Check the round outcomes and heat limits.</p>;
  return <div className="dk-box">
    <Curve points={points} label="Recovered GB by idle time (s)" />
    <p>First observed share of fill 1 capacity · {[.5,.9,1].map(t => {
      const time = firstObserved(points,t);
      return <span key={t}>{100*t}% {time == null ? "unobserved" : "at " + time + " s"}{" · "}</span>;
    })}</p>
    <p>Linear estimates · {times.map((s,i) => <span key={i}>{[50,90,100][i]}% {s == null ? "unbracketed" : s.toFixed(1)+" s"}{" · "}</span>)}</p>
    {!!intervals.length && <details><summary>Additional recovered capacity per second of idle</summary>
      {intervals.map((v,i) => <p key={i}>{v.start}–{v.end} s · {v.gbps == null ? "duplicate gap" : v.gbps.toFixed(3)+" GB/s"}</p>)}
      <p>Differences between bursts estimate recovery. A negative value means the later probe recovered less.</p>
    </details>}
    <p className="dim">{fullPass ? "Full passes between gaps." : "Chained rounds."} Heat-limited, stopped and unresolved drops are excluded. Points measure host writes before slowdown.</p>
  </div>;
}

export function ConsumerResults({results, selected:r}: {results:BenchResult[]; selected:BenchResult}) {
  const [limit,setLimit] = useState(100);
  const [maxLatency,setMaxLatency] = useState(100);
  const rate = rateAssessment(results,maxLatency);
  const comparable = results.filter(v => v.name === r.name && v.bs === r.bs && v.seq === r.seq && v.qd === r.qd && v.threads === r.threads && v.read_pct === r.read_pct && !v.sweep);
  const stats = repeatStats((comparable.length > 1 ? comparable.map(v=>v.mbps) : r.pass_mbps ?? []).map(v => v/1e6));
  const [stalls,setStalls] = useState("10, 50, 100, 500, 1000");
  const thresholds = [...new Set(stalls.split(",").map(Number).filter(n => n > 0 && Number.isFinite(n)))];
  const buffer = bufferDemand(r,limit);
  const reference = results.find(v => v.name === "Unloaded 4 KiB read" && v.ops_r >= 1000 && v.p99_us > 0);
  const measured = latencyCurve([r])[0];
  const [tolerance,setTolerance] = useState(10);
  const curve = writeCurve(r);
  const load = latencyCurve(results);
  const baseline = results.find(v => v.name === "Recovery baseline");
  const probes = results.filter(v => /^Recovery (read|assets|small|mixed|copy) ·/.test(v.name));
  const back = baseline && probes.find(v => v.lat_avg_us <= baseline.lat_avg_us * (1 + tolerance/100));
  const streams = r.stream_results ?? [];
  const floor = (seconds:number) => rollingFloor(r,seconds)?.toFixed(1) ?? "—";
  const read = r.ops_w ? r.hist_r : r.hist;
  const write = r.ops_r ? r.hist_w : r.hist;
  if (!curve.length && !load.length && !streams.length && !baseline && r.test_spec?.dist !== "paired-copy") return null;
  return <details className="dk-box" open={!!streams.length || !!baseline}>
    <summary>Transfer and responsiveness · {r.name}</summary>
    {stats && <p>{stats.count} passes · median {stats.median.toFixed(1)} MB/s · coefficient of variation {stats.cv?.toFixed(2) ?? "—"}%</p>}
    {rate.samples.length > 1 && <div>
      <label>Maximum acceptable latency (ms) <input type="number" min={1} value={maxLatency} onChange={e => setMaxLatency(Math.max(1,Number(e.target.value)))}/></label>
      <p>Highest consecutive passing rate · {rate.best == null ? "none" : rate.best+" MB/s"} over these test windows</p>
      <p className="dim">At least 3 s per row, 98% of target, no failed or unserved arrivals, final modeled backlog ≤ 100 ms of input or two blocks. Longer runs may exhaust the cache.</p>
      {rate.samples.map((s,i) => <span key={i}>{s.rate} → {s.achieved.toFixed(1)} MB/s ({s.ok ? "pass" : "outside limits"}){" · "}</span>)}
    </div>}
    {r.test_spec?.dist === "paired-copy" && <p>Linked copy · {(r.bytes_w/1073741824).toFixed(3)} GiB copied · {(r.bytes_w/1e6/Math.max(r.secs,0.001)).toFixed(1)} MB/s copied · {((r.bytes_w+r.bytes_r)/1073741824).toFixed(3)} GiB total traffic</p>}
    <div style={{display:"flex",flexWrap:"wrap"}}>
      <Curve points={curve} label="Write MB/s by cumulative GB · complete samples" line/>
      <Curve points={load} label="4 KiB QD1 read p99 (µs) by achieved write MB/s · ≥1,000 reads"/>
    </div>
    {curve.length > 0 && <div className="be-bar">
      <span>Lowest rolling MB/s · 1 s {floor(1)} · 10 s {floor(10)}</span>
      <label>Below MB/s <input type="number" min={0} value={limit} onChange={e => setLimit(Math.max(0,Number(e.target.value)))}/></label>
      <span>{(r.series.filter(b => b < limit*1e6).length*(r.series_ms ?? 100)/1000).toFixed(2)} s in complete samples</span>
      <span>Modeled backlog at {limit} MB/s · peak {buffer.peakMiB.toFixed(2)} MiB · final {buffer.endMiB.toFixed(2)} MiB</span>
    </div>}
    {baseline && <div className="be-bar">
      <label>Mean latency tolerance % <input type="number" min={0} value={tolerance} onChange={e => setTolerance(Math.max(0,Number(e.target.value)))}/></label>
      <span>Baseline {baseline.lat_avg_us.toFixed(1)} µs · first qualifying probe {back?.name ?? "not observed"}</span>
    </div>}
    {reference && measured && <p>Foreground p99 · {(measured.y/reference.p99_us).toFixed(2)}× unloaded latency ({reference.p99_us.toFixed(1)} µs)</p>}
    {streams.length > 0 && <table className="bn-table"><thead><tr><th>Stream</th><th>MB/s</th><th>Reads</th><th>Writes</th><th>Mean µs</th><th>p99 µs</th></tr></thead>
      <tbody>{streams.map((s,i) => <tr key={i}><td>{s.name}</td><td>{s.mbps.toFixed(2)}</td><td>{s.ops_r}</td><td>{s.ops_w}</td><td>{s.lat?.avg_us.toFixed(1) ?? "—"}</td><td>{s.ops_r+s.ops_w >= 1000 ? s.lat?.p99_us.toFixed(1) ?? "—" : "Too few I/Os"}</td></tr>)}</tbody></table>}
    <label>Stall thresholds (ms) <input value={stalls} onChange={e => setStalls(e.target.value)}/></label>
    <table className="bn-table"><caption>Stalls · exact count and summed request time for recorded thresholds. Ranges are histogram estimates.</caption>
      <thead><tr><th>Direction</th>{thresholds.map(ms => <th key={ms}>≥{ms} ms</th>)}</tr></thead>
      <tbody>{[read,write].map((hist,i) => hist?.some(n => n) && <tr key={i}><td>{i ? "Write" : "Read"}</td>{thresholds.map(ms => {
        const exact = r.stall_totals?.[i]?.[[10,50,100,500,1000].indexOf(ms)];
        return <td key={ms}>{exact ? exact[0]+" · "+(exact[1]/1000).toFixed(2)+" ms" : stallBounds(hist,ms)}</td>;
      })}</tr>)}</tbody>
    </table>
  </details>;
}
