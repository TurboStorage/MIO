import type { BenchRun, BenchResult } from "./types";
import type { ChartRows } from "./components/ChartExport";

type WindowRow = Pick<BenchResult, "start_ms"|"end_ms"|"secs"|"bs"|"qd"|"threads"|"seq"|"read_pct">;
export type GroupRecord = {cell?:BenchRun["cell"];status?:string;durable_outcome?:string;results:WindowRow[]};
export function groupWindows(a: GroupRecord, b: GroupRecord) {
  return Array.from({length:Math.max(a.results.length,b.results.length,1)},(_,i)=>{
    const left=a.results[i], right=b.results[i];
    const fail=(issue:string)=>({index:i+1,gap:null,overlap:null,issue});
    if(!a.cell || !b.cell || a.cell.host!==b.cell.host) return fail("Unrelated sessions");
    if(a.cell.member===b.cell.member) return fail("Same device");
    if(a.status!=="completed" || b.status!=="completed" ||
      [a,b].some(r=>r.durable_outcome && r.durable_outcome!=="complete"))return fail("Incomplete run");
    if(!left || !right)return fail("Missing row");
    if((["bs","threads","qd","read_pct","seq"] as const).some(k=>left[k]!==right[k]))return fail("Different workloads");
    for(const r of [left,right]) {
      if(!Number.isSafeInteger(r.start_ms) || !Number.isSafeInteger(r.end_ms) || !r.start_ms ||
        r.end_ms!<=r.start_ms || !(r.secs>0) || !Number.isFinite(r.secs) ||
        Math.abs(r.end_ms!-r.start_ms-r.secs*1000)>100) return fail("Check clock or duration");
    }
    const gap=Math.abs(left.start_ms!-right.start_ms!);
    const overlap=Math.max(0,Math.min(left.end_ms!,right.end_ms!)-Math.max(left.start_ms!,right.start_ms!));
    const issue=overlap===0 ? "No overlap" : gap>100 || Math.abs(left.end_ms!-right.end_ms!)>100 ? "Different windows" : "";
    return {index:i+1,gap,overlap,issue};
  });
}

export function summaryRows(run: BenchRun):ChartRows {
  return {headers:["Group","Member","Launch (UTC ms)","Row","Test","Engine","Start (UTC ms)","End (UTC ms)","Measured s","Read ops","Write ops","Bytes read","Bytes written","Latency source","Flags"],
    rows:run.results.map((r,i)=>[run.cell?.host,run.cell?.member,run.cell?.launch_ms,i+1,r.name,r.engine,r.start_ms,r.end_ms,r.secs,
      r.ops_r,r.ops_w,r.bytes_r,r.bytes_w,r.latency_source,r.flags?.join(" | ")])};
}

/** Build only when the user exports. Preserve each series' own units and bucket keys. */
export function evidenceRows(r: BenchResult):ChartRows {
 const rows:unknown[][]=[];
 const add=(pass:number|null,source:string,metric:string,bucket:unknown,value:unknown)=>{
   if(value!=null)rows.push([r.name,pass,source,metric,bucket,value]);
 };
 const engine=r.engine??"native";
 for(const key of ["series_ops","series","pass_mbps","sys_cpu_pct"] as const)
   r[key]?.forEach((value,index)=>add(key==="pass_mbps"?index+1:null,engine,key,index,value));
 for(const key of ["series_tail_ops","series_tail_bytes","series_last_ms","ds_batches","disk_mb_s","output_mb_s",
   "batch_lat_avg_us","batch_lat_p50_us","batch_lat_p99_us","batch_lat_max_us","temp_c_start","temp_c_end"] as const)
   add(null,engine,key,null,r[key]);
 r.hist64?.forEach(([index,count])=>add(null,engine,"hist64",index,count));
 r.lat_per_s?.forEach(second=>{
   for(const key of ["ops","mean_us","p50_us","p99_us","p999_us"] as const)
     add(null,engine,"lat_per_s."+key,second.s,second[key]);
 });
 r.external_passes?.forEach((p,i)=>{
   for(const key of ["version","requested_seconds","secs","ops_r","ops_w","estimated_ops","bytes_r","bytes_w",
     "bytes_per_s","iops","lat_avg_us","lat_max_us","user_cpu_pct","system_cpu_pct"] as const)
     add(i+1,p.engine??p.tool,key,null,p[key]);
   for(const key of ["read_clat_ns","write_clat_ns","read_pct_us","write_pct_us","pct_us","depth_pct"] as const)
     p[key]?.forEach(([k,value])=>add(i+1,p.engine??p.tool,key,k,value));
 });
 return {headers:["Test","Pass","Engine","Metric","Bucket or index","Value"],rows};
}

export function groupCode(id:number) {
 return Number.isSafeInteger(id) && id>=0 && id<2**48 ? id.toString(16).toUpperCase().padStart(12,"0").match(/.{4}/g)!.join(" ") : "unknown";
}
