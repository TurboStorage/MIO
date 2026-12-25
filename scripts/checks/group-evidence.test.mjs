import { test } from "node:test";
import assert from "node:assert/strict";
import { groupWindows, evidenceRows, summaryRows } from "../../src/groupEvidence.ts";
const row={name:"Read",bs:4096,threads:1,qd:1,read_pct:100,seq:true,ops_r:101,ops_w:0,start_ms:1000,end_ms:6000,secs:5};
const a={cell:{host:31,member:31,launch_ms:100},status:"completed",results:[row]};
const b={...a,cell:{host:31,member:32,launch_ms:110},results:[{...row,start_ms:1030,end_ms:6030}]};
test("paired runs report actual row overlap, not just launch time",()=>{
 assert.deepEqual(groupWindows(a,b)[0],{index:1,gap:30,overlap:4970,issue:""});
 assert.equal(groupWindows(a,a)[0].issue,"Same device");
 assert.equal(groupWindows(a,{...b,cell:null})[0].issue,"Unrelated sessions");
 assert.equal(groupWindows(a,{...b,results:[]})[0].issue,"Missing row");
 assert.equal(groupWindows(a,{...b,status:"stopped"})[0].issue,"Incomplete run");
 assert.equal(groupWindows(a,{...b,results:[{...row,qd:8}]})[0].issue,"Different workloads");
 assert.equal(groupWindows(a,{...b,results:[{...row,start_ms:7000,end_ms:12000}]})[0].issue,"No overlap");
 assert.equal(groupWindows(a,{...b,results:[{...row,end_ms:9000}]})[0].issue,"Check clock or duration");
});
test("evidence CSV rows preserve zero, absence, direction, and exact time bins including the partial tail",()=>{
 const result={...row,series_ops:[91],series_tail_ops:10,series_last_ms:8,hist64:[[19,101]],external_passes:[{tool:"fio",ops_r:10,ops_w:0,pct_us:[],read_clat_ns:[[10,10]],write_clat_ns:null,read_pct_us:[[99,0]],depth_pct:[]}]};
 const {rows}=evidenceRows(result);
 for(const key of ["read_clat_ns","read_pct_us","series_tail_ops","hist64"])assert.ok(rows.some(r=>r.includes(key)),key);
 assert.ok(rows.some(r=>r.includes("read_pct_us")&&r.includes(0)));
 assert.ok(!rows.some(r=>r.includes("write_clat_ns")));
 assert.equal(summaryRows(a).rows.length,1);
});
import { parseMapio } from "../../src/import/mapio.ts";
test("file import retains group timing evidence but never a target or launch settings",()=>{
 const input={...b,app_version:"0.1.1",when:900,schema_version:3,format_version:2,drive:"SECRET",tool_paths:["SECRET"],
  results:[{...b.results[0],mbps:100,iops:1,hist:[1],test_spec:{path:"SECRET"}}]};
 const imported=parseMapio(JSON.stringify(input),"read.json");
 assert.equal(groupWindows(a,imported.group)[0].gap,30);
 assert.ok(!JSON.stringify(imported).includes("SECRET"));
 assert.throws(()=>parseMapio(JSON.stringify({...input,cell:{host:-1,member:3,launch_ms:20}}),"bad.json"));
 assert.equal(parseMapio(JSON.stringify({...input,cell:undefined}),"old.json").group,undefined);
});
