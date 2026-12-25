import type { BenchResult } from "../types";
import { coverage, midpointCount } from "../captureCoverage";

function show(n?: number | null) {
  return n != null && Number.isFinite(n) ? n.toLocaleString(undefined, {maximumFractionDigits: 3}) : "—";
}

export function CaptureCoverage({row}: {row: BenchResult}) {
  const c = coverage(row);
  if (c.kind === "batch") return <div className="small dim">
    DirectStorage · {show(row.ds_batches)} batches · p50 {show(row.batch_lat_p50_us)} µs · p99 {show(row.batch_lat_p99_us)} µs per batch.
    Disk {show(row.disk_mb_s)} MB/s · output {show(row.output_mb_s)} MB/s.
  </div>;
  if (c.kind === "adapter") {
    if (!row.external_passes?.length) return <div className="small dim">Individual engine observations are unavailable for this result.</div>;
    return <details style={{marginTop:12}}>
      <summary>Engine measurements by pass ({row.external_passes.length})</summary>
      <p className="small dim">A dash means the engine supplied no value. Each engine defines its own latency window. fio bins count completion samples. The ≈ mark identifies operations estimated from rate and time.</p>
      <div style={{maxHeight:300,overflowY:"auto",paddingInlineEnd:6}} tabIndex={0} role="region" aria-label="Engine measurements">
        {row.external_passes.map((p,i)=><details key={i} style={{borderTop:"1px solid var(--border)",paddingBlock:6}}>
          <summary style={{cursor:"pointer",overflowWrap:"anywhere"}}>Pass {i+1} · {p.engine} · {show(p.secs)} s · mean {show(p.lat_avg_us)} µs</summary>
          <dl style={{display:"grid",gridTemplateColumns:"repeat(auto-fit,minmax(min(100%,140px),1fr))",gap:10,fontVariantNumeric:"tabular-nums"}}>
            {[
              ["Read ops",(p.estimated_ops && p.ops_r ? "≈" : "")+show(p.ops_r)],
              ["Write ops",(p.estimated_ops && p.ops_w ? "≈" : "")+show(p.ops_w)],
              ["Read samples",show(midpointCount(p.read_clat_ns))],
              ["Write samples",show(midpointCount(p.write_clat_ns))],
              ["User CPU (%)",show(p.user_cpu_pct)],["System CPU (%)",show(p.system_cpu_pct)],
              ["Read p99 (µs)",show(p.read_pct_us?.find(([q])=>q===99)?.[1])],
              ["Write p99 (µs)",show(p.write_pct_us?.find(([q])=>q===99)?.[1])],
            ].map(([label,value])=><div key={label} style={{overflowWrap:"anywhere"}}><dt className="small dim">{label}</dt><dd style={{margin:0}}>{value}</dd></div>)}
          </dl>
          {([["Combined or single direction",p.pct_us],["Read",p.read_pct_us],["Write",p.write_pct_us]] as const).map(([label,points])=>
            points?.length ? <details key={label}><summary>{label} · {points.length} percentiles</summary>
              {points.map(([q,us],idx)=><div key={idx}>p{q} · {show(us)} µs</div>)}
            </details> : null)}
          {!!p.depth_pct?.length && <details><summary>Reported queue depth</summary>{p.depth_pct.map(([depth,pct])=><div key={depth}>{depth} · {show(pct)}%</div>)}</details>}
        </details>)}
      </div>
    </details>;
  }
  return <div className="small dim" style={{marginTop:10}}>
    <strong>{{matched:"Sample counts match", mismatch:"Sample counts differ", incomplete:"Partial sample counts", unavailable:"Counts unavailable"}[c.state]}</strong>
    {" · "}{show(c.expected)} operations · {show(c.histogram)} latency samples · {show(c.timeline)} operations in time bins including the final partial bin.
    {c.state==="mismatch" && " Check the pass and measurement window before using these figures."}
  </div>;
}
