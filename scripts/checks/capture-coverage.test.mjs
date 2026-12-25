import { test } from "node:test";
import assert from "node:assert/strict";
import { coverage, midpointCount } from "../../src/captureCoverage.ts";
import { result, summarize } from "../group-read.mjs";
const row={ops_r:8,ops_w:2,hist64:[[5,2],[10,8]],series_ops:[3,5],series_tail_ops:2};
test("native coverage includes the partial bin exactly once",()=>{
  assert.equal(coverage(row).state,"matched");
  assert.equal(coverage({...row,series_tail_ops:0}).state,"mismatch");
  assert.equal(coverage({...row,series_tail_ops:null}).state,"incomplete");
  assert.equal(coverage({...row,hist64:[[1,Number.MAX_SAFE_INTEGER],[2,1]]}).state,"incomplete");
});
test("external percentiles and DirectStorage batches stay distinct from native counts",()=>{
  assert.equal(coverage({...row,ds_batches:3}).kind,"batch");
  assert.equal(coverage({...row,latency_source:"external_tool"}).kind,"adapter");
  assert.equal(midpointCount([[0,2],[10,3]]),5);
  for(const b of [null,[],[[2,-1]],[[1,2],[1,3]]])assert.equal(midpointCount(b),null);
});
const r={...row,bytes_r:32768,bytes_w:0,ops_w:0,secs:5,read_pct:100,qd:1,threads:1,seq:true,bs:4096,start_ms:1250,end_ms:6250,too_few_ios:[],flags:[]};
const run={results:[r],durable_outcome:"complete",status:"completed",drive:"secret",drive_model:"secret"};
test("summary excludes paths and rejects incomplete or writing runs",()=>{
  assert.equal(result({...run,results:[{...r,too_few_ios:["p99.99"]}]}).lowCount,true);
  assert.ok(!JSON.stringify(result(run)).includes("secret"));
  for(const v of [{...run,durable_outcome:"partial"},{...run,results:[r,r]},{...run,results:[{...r,ops_w:1}]}])assert.throws(()=>result(v));
});
test("shared start does not imply overlapping measurement windows",()=>{
  const a={...result(run),launch:1000};
  assert.deepEqual(summarize([a,a],1000).warnings,[]);
  assert.deepEqual(summarize([a,{...a,start:7250,end:12250}],1000).warnings,["window-mismatch"]);
  assert.ok(summarize([a,{...a,end:7000}],1000).warnings.includes("duration-mismatch"));
  assert.throws(()=>summarize([a],1000));
});

import { groupPlan, hostQuestion, rememberPeer, selectedPeer } from "../../src/groupPlan.ts";
test("Cell host requests are explicit and pairing codes are constrained",()=>{
  assert.equal(hostQuestion("Cell, find me a host?"),true);
  assert.equal(hostQuestion("discover nearby MapIO hosts"),true);
  assert.equal(hostQuestion("describe how to find a host"),false);
  assert.equal(rememberPeer("../file"),false);
  assert.ok(rememberPeer("001122AABBCC"));
  assert.equal(selectedPeer(),"001122AABBCC");
});
test("Cell matches reordered profile fields without arming a workload that can write or trim",()=>{
  const read={rows:[{read:100,bs:4096}],name:"File"};
  assert.equal(groupPlan(read),groupPlan({name:"File",rows:[{bs:4096,read:100}]}));
  for (const row of [{read:99},{read:100,step_kind:"trim"},{read:100,engine:"dstorage"}])assert.equal(groupPlan({rows:[row]}),"");
});
